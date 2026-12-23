//! Crew-voice generation helpers: bridge an external TTS service (GPT-SoVITS
//! compatible HTTP API), then inspect / trim / normalise the resulting WAV so it
//! can be handed to Wwise (or a community converter) and imported as `.wem`.

use anyhow::{bail, Context, Result};
use base64::Engine;
use std::path::Path;

const MAX_TTS_BYTES: usize = 32 * 1024 * 1024;

#[derive(serde::Serialize)]
pub struct WavInfoDto {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub duration_ms: u64,
    pub bytes: usize,
}

#[derive(Debug)]
struct Wav<'a> {
    data: &'a [u8],
    sample_rate: u32,
    channels: u16,
    bits: u16,
    block_align: u16,
}

fn parse_wav(raw: &[u8]) -> Result<Wav<'_>> {
    if raw.len() < 44 || &raw[0..4] != b"RIFF" || &raw[8..12] != b"WAVE" {
        bail!("不是有效的 WAV 文件（缺少 RIFF/WAVE 头）");
    }
    let mut pos = 12usize;
    let mut format: Option<(u32, u16, u32, u16, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= raw.len() {
        let id = &raw[pos..pos + 4];
        let size = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = pos.checked_add(8).context("WAV 块偏移溢出")?;
        let chunk_end = body.checked_add(size).context("WAV 块长度溢出")?;
        if id == b"fmt " {
            if size < 16 || chunk_end > raw.len() {
                bail!("WAV 的 fmt 块不完整");
            }
            let tag = u16::from_le_bytes(raw[body..body + 2].try_into().unwrap());
            let channels = u16::from_le_bytes(raw[body + 2..body + 4].try_into().unwrap());
            let sample_rate = u32::from_le_bytes(raw[body + 4..body + 8].try_into().unwrap());
            let block_align = u16::from_le_bytes(raw[body + 12..body + 14].try_into().unwrap());
            let bits = u16::from_le_bytes(raw[body + 14..body + 16].try_into().unwrap());
            format = Some((tag as u32, channels, sample_rate, block_align, bits));
        } else if id == b"data" {
            let end = chunk_end.min(raw.len());
            data = Some(&raw[body..end]);
        }
        pos = chunk_end.checked_add(size & 1).context("WAV 块对齐溢出")?;
        if pos > raw.len() { break; }
    }
    let data = data.context("WAV 缺少 data 块")?;
    let (format_tag, channels, sample_rate, block_align, bits) = format.context("WAV 缺少 fmt 块")?;
    if format_tag != 1 {
        bail!("仅支持未压缩 PCM WAV（当前格式标签 {format_tag}）");
    }
    if channels == 0 || sample_rate == 0 || !matches!(bits, 8 | 16 | 24 | 32) {
        bail!("WAV 的 fmt 字段无效");
    }
    let expected_align = (channels as usize) * bytes_per_sample(bits);
    if block_align as usize != expected_align {
        bail!("WAV 的 block_align 与 PCM 参数不一致");
    }
    Ok(Wav {
        data,
        sample_rate,
        channels,
        bits,
        block_align,
    })
}

fn bytes_per_sample(bits: u16) -> usize {
    (bits as usize).div_ceil(8)
}

fn build_wav(pcm: &[u8], sample_rate: u32, channels: u16, bits: u16) -> Result<Vec<u8>> {
    if channels == 0 || sample_rate == 0 || !matches!(bits, 8 | 16 | 24 | 32) {
        bail!("无效的 WAV 参数");
    }
    let block_align = (channels as u32)
        .checked_mul(bytes_per_sample(bits) as u32)
        .context("WAV block_align 溢出")?;
    if block_align > u16::MAX as u32 {
        bail!("WAV 声道数过多");
    }
    let byte_rate = sample_rate.checked_mul(block_align).context("WAV byte_rate 溢出")?;
    let data_size = u32::try_from(pcm.len()).context("WAV 数据超过 4 GiB")?;
    let riff_size = 36u32.checked_add(data_size).context("WAV 文件超过 4 GiB")?;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

fn duration_ms(wav: &Wav) -> u64 {
    let frame = wav.block_align as u64;
    if frame == 0 {
        return 0;
    }
    (wav.data.len() as u64 * 1000) / (wav.sample_rate as u64 * frame)
}

/// Percent-encode everything that is not an RFC 3986 unreserved character, so
/// Chinese prompt text survives the GET request.
fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for b in raw.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~' | b'/' | b':' | b'\\');
        if keep {
            out.push(*b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

async fn fetch_tts(
    service_url: &str,
    text: &str,
    ref_audio: &str,
    ref_text: &str,
    lang: &str,
) -> Result<Vec<u8>> {
    let base = service_url.trim().trim_end_matches('/');
    if base.is_empty() {
        bail!("请先填写语音服务地址");
    }
    let url = format!(
        "{base}/tts?text={}&text_lang={}&ref_audio_path={}&prompt_text={}&prompt_lang={}&media_type=wav&streaming=false",
        percent_encode(text),
        percent_encode(lang),
        percent_encode(ref_audio),
        percent_encode(ref_text),
        percent_encode(lang)
    );
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .context("创建 HTTP 客户端失败")?;
    let mut resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("无法连接语音服务 {base}（确认 GPT-SoVITS 已启动）"))?;
    if !resp.status().is_success() {
        bail!("语音服务返回 HTTP {}", resp.status());
    }
    if resp.content_length().map(|len| len > MAX_TTS_BYTES as u64).unwrap_or(false) {
        bail!("语音服务返回的数据过大，已拒绝接收");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.context("读取语音响应失败")? {
        if bytes.len().saturating_add(chunk.len()) > MAX_TTS_BYTES {
            bail!("语音服务返回的数据超过 {} MiB 上限，已中止接收", MAX_TTS_BYTES / 1024 / 1024);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("服务返回的不是 WAV（检查服务地址与模型）");
    }
    Ok(bytes)
}

#[tauri::command]
pub async fn tts_generate(
    service_url: String,
    text: String,
    ref_audio: String,
    ref_text: String,
    lang: String,
    out_path: String,
) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("请先输入要合成的文本。".into());
    }
    if ref_audio.trim().is_empty() {
        return Err("请先选择参考音频。".into());
    }
    let bytes = fetch_tts(&service_url, &text, &ref_audio, &ref_text, &lang)
        .await
        .map_err(|e| format!("{e:#}"))?;
    parse_wav(&bytes).map_err(|e| format!("服务返回的 WAV 无效：{e:#}"))?;
    let path = Path::new(&out_path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    resourcefs::write_atomic(path, &bytes).map_err(|e| format!("写入音频失败：{e}"))?;
    Ok(out_path)
}

#[tauri::command(async)]
pub fn wav_info(path: String) -> Result<WavInfoDto, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("读取音频失败：{e}"))?;
    let wav = parse_wav(&raw).map_err(|e| format!("{e:#}"))?;
    Ok(WavInfoDto {
        sample_rate: wav.sample_rate,
        channels: wav.channels,
        bits: wav.bits,
        duration_ms: duration_ms(&wav),
        bytes: wav.data.len(),
    })
}

#[tauri::command(async)]
pub fn wav_preview(path: String) -> Result<String, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("读取音频失败：{e}"))?;
    if raw.len() > MAX_TTS_BYTES {
        return Err(format!("音频文件超过 {} MiB，无法生成预览。", MAX_TTS_BYTES / 1024 / 1024));
    }
    parse_wav(&raw).map_err(|e| format!("{e:#}"))?;
    Ok(format!(
        "data:audio/wav;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(raw)
    ))
}

#[tauri::command(async)]
pub fn wav_trim(path: String, start_ms: u64, end_ms: u64, out_path: String) -> Result<String, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("读取音频失败：{e}"))?;
    let wav = parse_wav(&raw).map_err(|e| format!("{e:#}"))?;
    let total = duration_ms(&wav);
    let start = start_ms.min(total);
    let end = end_ms.min(total).max(start);
    let frame = (wav.block_align as usize).max(1);
    let start_byte = ((start * wav.sample_rate as u64 / 1000) as usize) * frame;
    let end_byte = ((end * wav.sample_rate as u64 / 1000) as usize) * frame;
    let start_byte = start_byte.min(wav.data.len());
    let end_byte = end_byte.min(wav.data.len()).max(start_byte);
    let out = build_wav(&wav.data[start_byte..end_byte], wav.sample_rate, wav.channels, wav.bits).map_err(|e| format!("{e:#}"))?;
    resourcefs::write_atomic(Path::new(&out_path), &out).map_err(|e| format!("写入音频失败：{e}"))?;
    Ok(out_path)
}

#[tauri::command(async)]
pub fn wav_normalize(path: String, target_db: f64, out_path: String) -> Result<String, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("读取音频失败：{e}"))?;
    let wav = parse_wav(&raw).map_err(|e| format!("{e:#}"))?;
    if wav.bits != 16 {
        return Err(format!("只支持 16-bit WAV 归一化（当前 {} bit）。", wav.bits));
    }
    if !target_db.is_finite() || !(-60.0..=0.0).contains(&target_db) {
        return Err("目标增益必须在 -60 dB 到 0 dB 之间。".into());
    }
    let mut pcm = wav.data.to_vec();
    let peak = pcm
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
        .max()
        .unwrap_or(0);
    if peak == 0 {
        return Err("音频是静音的，无法归一化。".into());
    }
    let target = 10f64.powf(target_db / 20.0) * i16::MAX as f64;
    let gain = target / peak as f64;
    for chunk in pcm.chunks_exact_mut(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 * gain;
        let clipped = sample.clamp(i16::MIN as f64, i16::MAX as f64) as i16;
        chunk.copy_from_slice(&clipped.to_le_bytes());
    }
    let out = build_wav(&pcm, wav.sample_rate, wav.channels, wav.bits).map_err(|e| format!("{e:#}"))?;
    resourcefs::write_atomic(Path::new(&out_path), &out).map_err(|e| format!("写入音频失败：{e}"))?;
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_wav(samples: &[i16], rate: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        build_wav(&bytes, rate, 1, 16).unwrap()
    }

    #[test]
    fn wav_roundtrip_parses_header() {
        let raw = pcm_wav(&[0; 480], 24000);
        let wav = parse_wav(&raw).unwrap();
        assert_eq!(wav.sample_rate, 24000);
        assert_eq!(wav.channels, 1);
        assert_eq!(wav.bits, 16);
        assert_eq!(duration_ms(&wav), 20);
    }

    #[test]
    fn trim_keeps_requested_span() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        let dst = dir.path().join("b.wav");
        std::fs::write(&src, pcm_wav(&[1000; 24000], 24000)).unwrap();
        wav_trim(src.to_string_lossy().into(), 5, 15, dst.to_string_lossy().into()).unwrap();
        let raw = std::fs::read(&dst).unwrap();
        let wav = parse_wav(&raw).unwrap();
        assert_eq!(duration_ms(&wav), 10);
    }

    #[test]
    fn normalize_scales_peak() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        let dst = dir.path().join("b.wav");
        std::fs::write(&src, pcm_wav(&[1000; 100], 24000)).unwrap();
        wav_normalize(src.to_string_lossy().into(), -6.0, dst.to_string_lossy().into()).unwrap();
        let raw = std::fs::read(&dst).unwrap();
        let wav = parse_wav(&raw).unwrap();
        let peak = wav
            .data
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap();
        // -6 dB ≈ 0.5012 * 32767 ≈ 16423
        assert!(peak > 15000 && peak < 18000, "peak = {peak}");
    }

    #[test]
    fn rejects_non_wav() {
        assert!(parse_wav(b"not a wav file").is_err());
    }

    #[test]
    fn rejects_non_pcm_format_instead_of_treating_it_as_pcm() {
        let mut raw = pcm_wav(&[1000; 100], 24000);
        // format tag is at offset 20 in the canonical 44-byte header
        raw[20..22].copy_from_slice(&3u16.to_le_bytes());
        let error = parse_wav(&raw).unwrap_err().to_string();
        assert!(error.contains("PCM"), "unexpected error: {error}");
    }
}
