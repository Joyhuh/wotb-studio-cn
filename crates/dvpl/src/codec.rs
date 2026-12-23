//! DVPL wire-format codec: pack (compress) and unpack (decompress).
//!
//! Wire format (last 20 bytes = footer):
//!
//! ```text
//! [data][input_size u32 LE][compressed_size u32 LE][crc32 u32 LE][compress_type u32 LE]["DVPL"]
//! ```
//!
//! `compress_type == 0` → uncompressed, `compress_type == 2` → single LZ4 block,
//! `compress_type == 4` → chunked LZ4 (mod-distribution format, 24-byte chunk table).

use anyhow::{anyhow, Context, Result};
use crc32fast::Hasher;
use lz4::block::{compress as lz4_compress, decompress as lz4_decompress};

const FOOTER_LEN: usize = 20;
/// Upper bound for a single unpacked resource. DVPL's footer is a u32, but a
/// hostile or corrupt file must not be able to make the tool allocate 4 GiB.
pub const MAX_UNCOMPRESSED_SIZE: usize = 512 * 1024 * 1024;

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut h = Hasher::new();
    h.update(data);
    h.finalize()
}

/// Compress `input` into DVPL wire format.
pub fn pack(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() > MAX_UNCOMPRESSED_SIZE {
        return Err(anyhow!(
            "input too large for dvpl: {} bytes exceeds the {} byte limit",
            input.len(),
            MAX_UNCOMPRESSED_SIZE
        ));
    }
    let input_size = u32::try_from(input.len()).context("input size does not fit in u32")?;
    let compressed = lz4_compress(input, None, false)
        .context("lz4 compression failed")?;
    let compressed_size = u32::try_from(compressed.len()).context("compressed size does not fit in u32")?;

    let mut out = Vec::new();

    if input_size <= compressed_size {
        // Storing uncompressed is smaller or equal — use compress_type 0.
        out.extend_from_slice(input);
        out.extend_from_slice(&input_size.to_le_bytes());
        out.extend_from_slice(&input_size.to_le_bytes());
        out.extend_from_slice(&crc32_ieee(input).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    } else {
        // compress_type 2 — LZ4 block. This matches stock game files: all
        // 32,509 compressed resources in a stock 11.21 install use type 2,
        // and type 1 does not occur anywhere, nor does the game loader
        // recognise it (files re-packed as type 1 were rejected by the
        // resource system).
        out.extend_from_slice(&compressed);
        out.extend_from_slice(&input_size.to_le_bytes());
        out.extend_from_slice(&compressed_size.to_le_bytes());
        out.extend_from_slice(&crc32_ieee(&compressed).to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
    }

    out.extend_from_slice(b"DVPL");
    Ok(out)
}

/// Decompress DVPL wire-format `input` and return the original payload.
pub fn unpack(input: &[u8]) -> Result<Vec<u8>> {
    if input.len() < FOOTER_LEN {
        return Err(anyhow!("input too small for dvpl footer"));
    }

    let (data_buf, footer) = input.split_at(input.len() - FOOTER_LEN);

    let original_size   = u32::from_le_bytes(footer[0..4].try_into().unwrap()) as usize;
    let compressed_size = u32::from_le_bytes(footer[4..8].try_into().unwrap()) as usize;
    let crc_expected    = u32::from_le_bytes(footer[8..12].try_into().unwrap());
    let compress_type   = u32::from_le_bytes(footer[12..16].try_into().unwrap());

    if &footer[16..20] != b"DVPL" {
        return Err(anyhow!("invalid dvpl magic"));
    }

    if original_size > MAX_UNCOMPRESSED_SIZE {
        return Err(anyhow!(
            "declared original_size {} exceeds the {} byte limit",
            original_size,
            MAX_UNCOMPRESSED_SIZE
        ));
    }

    match compress_type {
        // Type 0 — stored verbatim. Stock files still carry a valid CRC over
        // the stored bytes, so corruption is caught the same way as type 2.
        0 => {
            if compressed_size != data_buf.len() || original_size != data_buf.len() {
                return Err(anyhow!("compressed_size in footer does not match data length"));
            }
            if crc_expected != crc32_ieee(data_buf) {
                return Err(anyhow!("crc32 mismatch"));
            }
            Ok(data_buf.to_vec())
        }
        // Type 2 — one LZ4 block covering the whole payload.
        2 => {
            if original_size > i32::MAX as usize {
                return Err(anyhow!("original_size is too large for a single LZ4 block"));
            }
            if compressed_size != data_buf.len() {
                return Err(anyhow!("compressed_size in footer does not match data length"));
            }
            if crc_expected != crc32_ieee(data_buf) {
                return Err(anyhow!("crc32 mismatch"));
            }
            let expected = i32::try_from(original_size).context("original_size does not fit in i32")?;
            let out = lz4_decompress(data_buf, Some(expected))
                .map_err(|e| anyhow!("lz4 decompress failed: {e}"))?;
            if out.len() != original_size {
                return Err(anyhow!("decompressed size mismatch: got {} expected {}", out.len(), original_size));
            }
            Ok(out)
        }
        // Type 4 — chunked LZ4 used by mod packages. The footer stores
        // compressed_size = 0 and crc32 = 0, so those fields are not checked;
        // each chunk is an independent LZ4 block listed in a 24-byte table.
        4 => {
            let out = unpack_type4(data_buf, original_size)?;
            if out.len() != original_size {
                return Err(anyhow!("decompressed size mismatch: got {} expected {}", out.len(), original_size));
            }
            Ok(out)
        }
        other => Err(anyhow!("unsupported compress_type {other}")),
    }
}

/// Decode the chunked LZ4 payload used by type-4 (mod) DVPL files.
///
/// Layout: `[u32 chunk_count][chunk_count × 24B entry][chunk data...]`.
/// Each entry is `offset | 0 | 0 | compressed_size | 0 | original_size`
/// (all u32 LE, offsets relative to the start of the payload).
fn unpack_type4(payload: &[u8], declared_size: usize) -> Result<Vec<u8>> {
    if payload.len() < 4 {
        return Err(anyhow!("type-4 payload too small"));
    }
    let count = u32::from_le_bytes(payload[0..4].try_into().unwrap()) as usize;
    let table_end = 4usize
        .checked_add(count.checked_mul(24).ok_or_else(|| anyhow!("type-4 chunk count overflow"))?)
        .ok_or_else(|| anyhow!("type-4 chunk count overflow"))?;
    if payload.len() < table_end {
        return Err(anyhow!("type-4 chunk table exceeds payload"));
    }

    struct Chunk {
        offset: usize,
        compressed_size: usize,
        original_size: usize,
    }

    let mut chunks = Vec::with_capacity(count);
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(count);
    let mut total_output = 0usize;
    for index in 0..count {
        let base = 4 + index * 24;
        let entry = &payload[base..base + 24];
        let offset = u32::from_le_bytes(entry[0..4].try_into().unwrap()) as usize;
        let compressed_size = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        let original_size = u32::from_le_bytes(entry[20..24].try_into().unwrap()) as usize;
        let end = offset
            .checked_add(compressed_size)
            .ok_or_else(|| anyhow!("type-4 chunk {index} offset overflow"))?;
        if offset < table_end {
            return Err(anyhow!("type-4 chunk {index} overlaps the chunk table"));
        }
        if end > payload.len() {
            return Err(anyhow!("type-4 chunk {index} exceeds payload"));
        }
        if original_size > i32::MAX as usize {
            return Err(anyhow!("type-4 chunk {index} original_size is too large"));
        }
        // Validate the complete table before decompressing anything so a
        // corrupt footer cannot make us allocate more than the declared size.
        total_output = total_output
            .checked_add(original_size)
            .ok_or_else(|| anyhow!("type-4 total output size overflow"))?;
        if total_output > declared_size || total_output > MAX_UNCOMPRESSED_SIZE {
            return Err(anyhow!("type-4 chunk sizes exceed the declared original_size"));
        }
        ranges.push((offset, end));
        chunks.push(Chunk { offset, compressed_size, original_size });
    }
    if total_output != declared_size {
        return Err(anyhow!(
            "type-4 chunk sizes sum to {total_output}, expected {declared_size}"
        ));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(anyhow!("type-4 chunk data ranges overlap"));
        }
    }

    let mut out = Vec::new();
    out.try_reserve_exact(declared_size)
        .map_err(|e| anyhow!("failed to allocate {declared_size} bytes for type-4 output: {e}"))?;
    for (index, chunk) in chunks.iter().enumerate() {
        let block = &payload[chunk.offset..chunk.offset + chunk.compressed_size];
        if chunk.compressed_size == chunk.original_size {
            out.extend_from_slice(block);
            continue;
        }
        if chunk.compressed_size == 0 {
            return Err(anyhow!("type-4 chunk {index} is empty but declares output"));
        }
        let expected = i32::try_from(chunk.original_size).context("chunk size does not fit in i32")?;
        let decoded = lz4_decompress(block, Some(expected))
            .map_err(|e| anyhow!("type-4 chunk {index} lz4 decompress failed: {e}"))?;
        if decoded.len() != chunk.original_size {
            return Err(anyhow!("type-4 chunk {index} size mismatch"));
        }
        out.extend_from_slice(&decoded);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_compressed_payload_uses_type_2() {
        // Stock game files use compress_type 2 for LZ4 payloads; type 1 is not
        // recognised by the game, so pack() must never emit it.
        let data = b"compressible payload ".repeat(4_000);
        let packed = pack(&data).expect("pack");
        let footer = &packed[packed.len() - 20..];
        let compress_type = u32::from_le_bytes(footer[12..16].try_into().unwrap());
        assert_eq!(compress_type, 2, "compressed payload must be type 2, not 1");
        assert_eq!(unpack(&packed).unwrap(), data);
    }

    #[test]
    fn round_trip_small() {
        let data = b"hello world, this is a test string for the dvpl codec!";
        let packed = pack(data).unwrap();
        let unpacked = unpack(&packed).unwrap();
        assert_eq!(unpacked, data);
    }

    #[test]
    fn round_trip_empty() {
        let packed = pack(&[]).unwrap();
        let unpacked = unpack(&packed).unwrap();
        assert!(unpacked.is_empty());
    }

    #[test]
    fn round_trip_repetitive() {
        // Highly compressible data — exercises the LZ4 path.
        let data: Vec<u8> = b"AAAAAAAAAA".repeat(1000);
        let packed = pack(&data).unwrap();
        assert!(packed.len() < data.len(), "LZ4 should compress repetitive data");
        let unpacked = unpack(&packed).unwrap();
        assert_eq!(unpacked, data);
    }

    #[test]
    fn bad_magic_rejected() {
        let mut packed = pack(b"test").unwrap();
        let len = packed.len();
        packed[len - 4] = b'X'; // corrupt magic
        assert!(unpack(&packed).is_err());
    }

    #[test]
    fn bad_crc_rejected() {
        let mut packed = pack(b"test").unwrap();
        let len = packed.len();
        // CRC is at bytes [len-12..len-8]
        packed[len - 12] ^= 0xFF;
        assert!(unpack(&packed).is_err());
    }

    #[test]
    fn unpack_type4_chunked_payload() {
        // Type-4 files (mod distribution format) keep the payload in fixed-size
        // LZ4 chunks listed in a 24-byte table; the footer has comp = crc = 0.
        let a: Vec<u8> = b"AAAA".repeat(4_000);
        let b: Vec<u8> = b"BBBB".repeat(1_000);
        let ca = lz4_compress(&a, None, false).unwrap();
        let cb = lz4_compress(&b, None, false).unwrap();

        let mut payload = Vec::new();
        payload.extend_from_slice(&2u32.to_le_bytes());
        let table_start = payload.len();
        payload.extend_from_slice(&[0u8; 48]);
        let off_a = payload.len();
        payload.extend_from_slice(&ca);
        let off_b = payload.len();
        payload.extend_from_slice(&cb);

        let write_entry = |buf: &mut [u8], index: usize, off: usize, csize: usize, osize: usize| {
            let base = table_start + index * 24;
            buf[base..base + 4].copy_from_slice(&(off as u32).to_le_bytes());
            buf[base + 12..base + 16].copy_from_slice(&(csize as u32).to_le_bytes());
            buf[base + 20..base + 24].copy_from_slice(&(osize as u32).to_le_bytes());
        };
        write_entry(&mut payload, 0, off_a, ca.len(), a.len());
        write_entry(&mut payload, 1, off_b, cb.len(), b.len());

        let total = a.len() + b.len();
        let mut file = payload;
        file.extend_from_slice(&(total as u32).to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&4u32.to_le_bytes());
        file.extend_from_slice(b"DVPL");

        let out = unpack(&file).expect("unpack type 4");
        assert_eq!(out.len(), total);
        assert_eq!(&out[..a.len()], &a[..]);
        assert_eq!(&out[a.len()..], &b[..]);
    }

    fn type4_file(payload: &[u8], declared_size: u32) -> Vec<u8> {
        let mut file = payload.to_vec();
        file.extend_from_slice(&declared_size.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&0u32.to_le_bytes());
        file.extend_from_slice(&4u32.to_le_bytes());
        file.extend_from_slice(b"DVPL");
        file
    }

    #[test]
    fn type0_rejects_mismatched_original_size() {
        let mut packed = pack(b"hello").unwrap();
        let len = packed.len();
        packed[len - 20..len - 16].copy_from_slice(&999u32.to_le_bytes());
        assert!(unpack(&packed).is_err());
    }

    #[test]
    fn rejects_oversized_declared_output_before_decoding() {
        let mut packed = pack(b"hello").unwrap();
        let len = packed.len();
        let oversized = (MAX_UNCOMPRESSED_SIZE as u32).saturating_add(1);
        packed[len - 20..len - 16].copy_from_slice(&oversized.to_le_bytes());
        let error = unpack(&packed).unwrap_err().to_string();
        assert!(error.contains("limit"), "unexpected error: {error}");
    }

    #[test]
    fn type4_rejects_size_mismatch_and_overlap_before_decompressing() {
        let a = b"AAAA".repeat(4000);
        let compressed = lz4_compress(&a, None, false).unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(&2u32.to_le_bytes());
        payload.extend_from_slice(&[0u8; 48]);
        let first = payload.len();
        payload.extend_from_slice(&compressed);
        let second = payload.len();
        payload.extend_from_slice(&compressed);
        for (i, offset) in [first, second].into_iter().enumerate() {
            let base = 4 + i * 24;
            payload[base..base + 4].copy_from_slice(&(offset as u32).to_le_bytes());
            payload[base + 12..base + 16].copy_from_slice(&(compressed.len() as u32).to_le_bytes());
            payload[base + 20..base + 24].copy_from_slice(&(a.len() as u32).to_le_bytes());
        }
        // The footer claims fewer bytes than the chunks actually produce.
        assert!(unpack(&type4_file(&payload, a.len() as u32)).is_err());
        // Two entries may not reference the same chunk bytes.
        let base = 4 + 24;
        payload[base..base + 4].copy_from_slice(&(first as u32).to_le_bytes());
        assert!(unpack(&type4_file(&payload, (a.len() * 2) as u32)).is_err());
    }
}
