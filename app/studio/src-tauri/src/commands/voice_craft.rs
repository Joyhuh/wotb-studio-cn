//! 语音包制作：解析 Wwise bank 的媒体槽位，按槽位替换媒体（借用其他语言 / 导入 .wem），
//! 重建 bank（BKHD 与 HIRC 原样保留，只重排 DIDX 与 DATA）后导出或安装。
//!
//! 游戏语音 bank 是 `[BKHD][DIDX][DATA][HIRC]` 的 Wwise 容器：
//! - DIDX 每条 12 字节：`media_id u32 | offset u32（相对 DATA）| size u32`
//! - DATA 中每条媒体按 16 字节对齐，媒体本身是 WAVE 容器（Wwise Vorbis）
//! - HIRC 按 media_id 引用媒体，因此替换媒体时**必须保留原 media_id**。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tauri::command;

use super::voice::{backup_file, lang_label};

const BANK_FILE: &str = "voiceover_crew.bnk.dvpl";
const WWISE_VERSION: u32 = 135;
const MEDIA_ALIGN: usize = 16;

#[derive(Serialize, Clone)]
pub struct CraftSlotDto {
    pub index: usize,
    pub id: u32,
    pub size: u64,
    /// 根据 WAV 的 nAvgBytesPerSec 估算的时长（毫秒）。
    pub duration_ms: u64,
}

#[derive(Deserialize, Clone)]
pub struct CraftEditDto {
    /// 槽位序号（0 起）。
    pub index: usize,
    /// `lang` = 从其他语言 bank 借同序号媒体；`wem` = 导入外部 .wem 文件。
    pub kind: String,
    /// 语言代码或 .wem 文件路径。
    pub source: String,
}

#[derive(Clone)]
struct MediaEntry {
    id: u32,
}

struct BankData {
    /// BKHD chunk 原始字节（含 8 字节头）。
    bkhd: Vec<u8>,
    /// HIRC chunk 原始字节（含 8 字节头）。
    hirc: Vec<u8>,
    entries: Vec<MediaEntry>,
    medias: Vec<Vec<u8>>,
}

fn wwise_root(root: &Path) -> PathBuf {
    root.join("Data").join("WwiseSound")
}

fn bank_path(root: &Path, lang: &str) -> PathBuf {
    wwise_root(root).join(lang).join(BANK_FILE)
}

/// 返回 `(tag, body_start, body_len)`。
fn find_chunks(data: &[u8]) -> Result<Vec<([u8; 4], usize, usize)>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let tag: [u8; 4] = data[pos..pos + 4].try_into().expect("4 bytes");
        let len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().expect("4 bytes")) as usize;
        let start = pos + 8;
        let end = start.checked_add(len).context("bank chunk length overflow")?;
        if end > data.len() {
            bail!("bank 结构损坏：chunk {:?} 超出文件长度", tag);
        }
        out.push((tag, start, len));
        pos = end;
    }
    Ok(out)
}

fn parse_bank(data: &[u8]) -> Result<BankData> {
    if data.len() < 12 || &data[0..4] != b"BKHD" {
        bail!("不是有效的 Wwise bank 文件（缺少 BKHD 头）");
    }
    let version = u32::from_le_bytes(data[8..12].try_into().expect("4 bytes"));
    if version != WWISE_VERSION {
        bail!("bank 版本为 {version}，游戏需要 {WWISE_VERSION}");
    }
    let chunks = find_chunks(data)?;
    let mut seen = std::collections::HashSet::new();
    for (tag, _, _) in &chunks {
        if !matches!(tag, b"BKHD" | b"DIDX" | b"DATA" | b"HIRC") {
            bail!("bank 含有暂不支持的块 {}，为避免丢失数据已拒绝处理", String::from_utf8_lossy(tag));
        }
        if !seen.insert(*tag) {
            bail!("bank 含有重复的块 {}", String::from_utf8_lossy(tag));
        }
    }
    let locate = |tag: &[u8; 4]| -> Option<(usize, usize)> {
        chunks
            .iter()
            .find(|(t, _, _)| t == tag)
            .map(|(_, start, len)| (*start, *len))
    };
    let (didx_start, didx_len) = locate(b"DIDX").context("bank 缺少 DIDX 块")?;
    let (data_start, data_len) = locate(b"DATA").context("bank 缺少 DATA 块")?;
    let (hirc_start, hirc_len) = locate(b"HIRC").context("bank 缺少 HIRC 块")?;
    let (bkhd_start, bkhd_len) = locate(b"BKHD").context("bank 缺少 BKHD 块")?;
    if bkhd_len < 4 {
        bail!("BKHD 块长度不足，无法读取版本号");
    }

    // 完整 chunk（8 字节头 + body）原样保留。
    let bkhd = data[bkhd_start - 8..bkhd_start + bkhd_len].to_vec();
    let hirc = data[hirc_start - 8..hirc_start + hirc_len].to_vec();
    let _ = (didx_len, data_start, data_len);

    let didx = &data[didx_start..didx_start + didx_len];
    if didx.len() % 12 != 0 {
        bail!("DIDX 块长度不是 12 的倍数");
    }
    let data_body = &data[data_start..data_start + data_len];
    let mut entries = Vec::new();
    let mut medias = Vec::new();
    let mut media_ids = std::collections::HashSet::new();
    for offset in (0..didx.len()).step_by(12) {
        let id = u32::from_le_bytes(didx[offset..offset + 4].try_into().expect("4 bytes"));
        let moff = u32::from_le_bytes(didx[offset + 4..offset + 8].try_into().expect("4 bytes")) as usize;
        let msize = u32::from_le_bytes(didx[offset + 8..offset + 12].try_into().expect("4 bytes")) as usize;
        let media_end = moff.checked_add(msize).context("媒体数据偏移溢出")?;
        if media_end > data_body.len() {
            bail!("媒体数据越界（条目 {}）", entries.len());
        }
        if msize == 0 {
            bail!("媒体数据为空（条目 {}，media_id {id}）", entries.len());
        }
        if !media_ids.insert(id) {
            bail!("DIDX 含有重复的 media_id {id}");
        }
        entries.push(MediaEntry { id });
        medias.push(data_body[moff..moff + msize].to_vec());
    }
    if entries.is_empty() {
        bail!("bank 中没有媒体条目");
    }
    Ok(BankData { bkhd, hirc, entries, medias })
}

/// Strict entry point used by `voice_switch` and `voice_import` as well.
pub(crate) fn validate_bank(data: &[u8]) -> Result<()> {
    parse_bank(data).map(|_| ())
}

fn build_bank(bank: &BankData, medias: &[Vec<u8>]) -> Result<Vec<u8>> {
    if bank.entries.len() != medias.len() {
        bail!("媒体数量与槽位数量不一致");
    }
    let mut didx = Vec::with_capacity(bank.entries.len() * 12);
    let mut body = Vec::new();
    for (entry, media) in bank.entries.iter().zip(medias.iter()) {
        if media.is_empty() {
            bail!("槽位 {} 的媒体为空", entry.id);
        }
        let offset = u32::try_from(body.len()).context("DATA 块超过 u32 偏移上限")?;
        let media_len = u32::try_from(media.len()).context("媒体超过 u32 长度上限")?;
        body.extend_from_slice(media);
        while body.len() % MEDIA_ALIGN != 0 {
            body.push(0);
        }
        didx.extend_from_slice(&entry.id.to_le_bytes());
        didx.extend_from_slice(&offset.to_le_bytes());
        didx.extend_from_slice(&media_len.to_le_bytes());
    }
    let didx_len = u32::try_from(didx.len()).context("DIDX 块超过 u32 长度上限")?;
    let body_len = u32::try_from(body.len()).context("DATA 块超过 u32 长度上限")?;
    let capacity = bank
        .bkhd
        .len()
        .checked_add(8 + didx.len() + 8 + body.len() + bank.hirc.len())
        .context("bank 总长度溢出")?;
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(&bank.bkhd);
    out.extend_from_slice(b"DIDX");
    out.extend_from_slice(&didx_len.to_le_bytes());
    out.extend_from_slice(&didx);
    out.extend_from_slice(b"DATA");
    out.extend_from_slice(&body_len.to_le_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&bank.hirc);
    Ok(out)
}

fn read_bank(root: &Path, lang: &str) -> Result<BankData> {
    super::voice::validate_lang(lang).map_err(|e| anyhow::anyhow!(e))?;
    let path = bank_path(root, lang);
    let raw = fs::read(&path).with_context(|| format!("无法读取语音包 {}", path.display()))?;
    let data = dvpl::unpack(&raw).with_context(|| format!("无法解包 {}", path.display()))?;
    parse_bank(&data)
}

/// 估算 WAV 时长度（毫秒）。
fn wav_duration_ms(media: &[u8]) -> u64 {
    if media.len() < 12 || &media[0..4] != b"RIFF" || &media[8..12] != b"WAVE" {
        return 0;
    }
    let mut pos = 12usize;
    while pos + 8 <= media.len() {
        let cid = &media[pos..pos + 4];
        let csize = u32::from_le_bytes(media[pos + 4..pos + 8].try_into().unwrap_or([0; 4])) as usize;
        let body_start = pos + 8;
        if cid == b"fmt " && csize >= 12 && body_start + 12 <= media.len() {
            let bytes_per_sec = i32::from_le_bytes(media[body_start + 8..body_start + 12].try_into().unwrap_or([0; 4]));
            let mut total = 0u64;
            let mut p = 12usize;
            while p + 8 <= media.len() {
                let id = &media[p..p + 4];
                let sz = u32::from_le_bytes(media[p + 4..p + 8].try_into().unwrap_or([0; 4])) as usize;
                if id == b"data" {
                    total = sz as u64;
                    break;
                }
                p += 8 + sz + (sz & 1);
            }
            if bytes_per_sec > 0 {
                return total * 1000 / bytes_per_sec.max(1) as u64;
            }
            return 0;
        }
        pos += 8 + csize + (csize & 1);
    }
    0
}

#[command(async)]
pub fn voice_craft_slots(root: String, lang: String) -> Result<Vec<CraftSlotDto>, String> {
    let bank = read_bank(Path::new(&root), &lang).map_err(|e| format!("{e:#}"))?;
    Ok(bank
        .entries
        .iter()
        .zip(bank.medias.iter())
        .enumerate()
        .map(|(index, (entry, media))| CraftSlotDto {
            index,
            id: entry.id,
            size: media.len() as u64,
            duration_ms: wav_duration_ms(media),
        })
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WemFormat {
    format_tag: u16,
    channels: u16,
    sample_rate: u32,
}

/// Parse the RIFF container and return the format fields that must match the
/// slot being replaced. A plain PCM WAV is a valid RIFF/WAVE file, so the magic
/// bytes alone are not enough to tell whether Wwise can decode it.
fn inspect_wem(bytes: &[u8]) -> Result<WemFormat> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("不是有效的 .wem/.wav 媒体（需要 RIFF/WAVE 容器）");
    }
    let mut pos = 12usize;
    let mut format: Option<WemFormat> = None;
    let mut data_size: Option<usize> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().expect("4 bytes")) as usize;
        let body = pos + 8;
        let end = body.checked_add(size).context("RIFF 子块长度溢出")?;
        if end > bytes.len() {
            bail!("RIFF 子块超出文件长度");
        }
        if id == b"fmt " {
            if size < 16 {
                bail!("WEM 的 fmt 块长度不足");
            }
            let tag = u16::from_le_bytes(bytes[body..body + 2].try_into().expect("2 bytes"));
            let channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().expect("2 bytes"));
            let sample_rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().expect("4 bytes"));
            if channels == 0 || sample_rate == 0 {
                bail!("WEM 的 fmt 块字段无效（声道数或采样率为 0）");
            }
            format = Some(WemFormat { format_tag: tag, channels, sample_rate });
        } else if id == b"data" {
            data_size = Some(size);
        }
        pos = end + (size & 1);
    }
    let format = format.context("WEM 缺少 fmt 块")?;
    if data_size.unwrap_or(0) == 0 {
        bail!("WEM 缺少 data 块或音频数据为空");
    }
    Ok(format)
}

/// 导出单条媒体原样为 `.wem`，供试听/对照（用于确认某条台词对应的序号）。
#[command(async)]
pub fn voice_craft_export_media(
    root: String,
    lang: String,
    index: usize,
    out_path: String,
) -> Result<u64, String> {
    let bank = read_bank(Path::new(&root), &lang).map_err(|e| format!("{e:#}"))?;
    let media = bank
        .medias
        .get(index)
        .ok_or_else(|| format!("槽位序号 {index} 超出范围（共 {} 条）", bank.medias.len()))?;
    resourcefs::write_atomic(Path::new(&out_path), media).map_err(|e| format!("写入 {out_path} 失败：{e}"))?;
    Ok(media.len() as u64)
}

/// 按编辑表应用媒体替换：`lang` 借其他语言同序号媒体，`wem` 导入外部文件。
fn apply_edits(
    root: &Path,
    template: &BankData,
    edits: &[CraftEditDto],
) -> Result<Vec<Vec<u8>>> {
    let mut medias = template.medias.clone();
    for edit in edits {
        if edit.index >= medias.len() {
            bail!("槽位序号 {} 超出范围（共 {} 条）", edit.index, medias.len());
        }
        let media = match edit.kind.as_str() {
            "lang" => {
                let other = read_bank(root, &edit.source)
                    .with_context(|| format!("无法读取{}语音包", lang_label(&edit.source)))?;
                let wanted_id = template.entries[edit.index].id;
                let other_index = other.entries.iter().position(|entry| entry.id == wanted_id)
                    .ok_or_else(|| anyhow::anyhow!(
                        "{}语音包缺少 media_id {wanted_id}，无法按 ID 借用（不再按序号猜测）",
                        lang_label(&edit.source)
                    ))?;
                other.medias[other_index].clone()
            }
            "wem" => {
                let path = Path::new(&edit.source);
                let bytes = fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
                let imported = inspect_wem(&bytes)?;
                let expected = inspect_wem(&template.medias[edit.index])
                    .with_context(|| format!("模板槽位 {} 的媒体不是可识别的 RIFF/WAVE", edit.index))?;
                if imported.format_tag != expected.format_tag
                    || imported.channels != expected.channels
                    || imported.sample_rate != expected.sample_rate
                {
                    bail!(
                        "导入媒体的编码与模板槽位不一致（格式 {:#06x} / {} 声道 / {} Hz；模板为 {:#06x} / {} 声道 / {} Hz）。普通 WAV 请先用 Wwise 转换为 .wem。",
                        imported.format_tag, imported.channels, imported.sample_rate,
                        expected.format_tag, expected.channels, expected.sample_rate
                    );
                }
                bytes
            }
            other => bail!("未知的替换来源：{other}"),
        };
        medias[edit.index] = media;
    }
    Ok(medias)
}

fn build_with_edits(root: &Path, lang: &str, edits: &[CraftEditDto]) -> Result<Vec<u8>> {
    let template = read_bank(root, lang)?;
    let medias = apply_edits(root, &template, edits)?;
    build_bank(&template, &medias)
}

#[command(async)]
pub fn voice_craft_build(
    root: String,
    lang: String,
    edits: Vec<CraftEditDto>,
    out_path: String,
) -> Result<String, String> {
    let bank = build_with_edits(Path::new(&root), &lang, &edits).map_err(|e| format!("{e:#}"))?;
    let path = Path::new(&out_path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("无法创建目录：{e}"))?;
        }
    }
    resourcefs::write_atomic(path, &bank).map_err(|e| format!("无法写入 {}：{e}", path.display()))?;
    Ok(format!(
        "已导出 {} 条语音的 bank（{} 字节）到 {}",
        edits.len(),
        bank.len(),
        path.display()
    ))
}

fn install_at(root: &Path, lang: &str, edits: &[CraftEditDto]) -> Result<String> {
    let bank = build_with_edits(root, lang, edits)?;
    let packed = dvpl::pack(&bank)?;
    let target = bank_path(root, lang);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).with_context(|| format!("无法创建目录 {}", parent.display()))?;
    }
    let backup = if target.is_file() {
        Some(backup_file(&target)?)
    } else {
        None
    };
    resourcefs::write_atomic(&target, &packed).with_context(|| format!("无法写入语音文件 {}", target.display()))?;
    Ok(match backup {
        Some(path) => format!(
            "已把 {} 条自定义语音安装到{}（原文件备份为 {}）",
            edits.len(),
            lang_label(lang),
            path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        ),
        None => format!("已把 {} 条自定义语音安装到{}", edits.len(), lang_label(lang)),
    })
}

#[command(async)]
pub fn voice_craft_install(root: String, lang: String, edits: Vec<CraftEditDto>) -> Result<String, String> {
    crate::commands::runtime::ensure_game_stopped()?;
    install_at(Path::new(&root), &lang, &edits).map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn wav_media(len: usize, seed: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((len + 36) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&[0xFF, 0xFF]); // tag
        out.extend_from_slice(&1u16.to_le_bytes()); // channels
        out.extend_from_slice(&24000u32.to_le_bytes()); // sample rate
        out.extend_from_slice(&24000u32.to_le_bytes()); // bytes/sec
        out.extend_from_slice(&1u16.to_le_bytes()); // align
        out.extend_from_slice(&8u16.to_le_bytes()); // bits
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(len as u32).to_le_bytes());
        out.extend(std::iter::repeat(seed).take(len));
        out
    }

    fn synth_bank(medias: &[Vec<u8>]) -> Vec<u8> {
        let mut didx = Vec::new();
        let mut body = Vec::new();
        for (i, media) in medias.iter().enumerate() {
            let offset = body.len() as u32;
            body.extend_from_slice(media);
            while body.len() % MEDIA_ALIGN != 0 {
                body.push(0);
            }
            didx.extend_from_slice(&(1000 + i as u32).to_le_bytes());
            didx.extend_from_slice(&offset.to_le_bytes());
            didx.extend_from_slice(&(media.len() as u32).to_le_bytes());
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"BKHD");
        out.extend_from_slice(&24u32.to_le_bytes());
        out.extend_from_slice(&135u32.to_le_bytes());
        out.extend_from_slice(&[0u8; 20]);
        out.extend_from_slice(b"DIDX");
        out.extend_from_slice(&(didx.len() as u32).to_le_bytes());
        out.extend_from_slice(&didx);
        out.extend_from_slice(b"DATA");
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(b"HIRC");
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    #[test]
    fn parse_and_rebuild_is_byte_identical() {
        let original = synth_bank(&[wav_media(100, 1), wav_media(37, 2), wav_media(200, 3)]);
        let bank = parse_bank(&original).unwrap();
        assert_eq!(bank.entries.len(), 3);
        assert_eq!(bank.medias[1].len(), wav_media(37, 2).len());
        let rebuilt = build_bank(&bank, &bank.medias).unwrap();
        assert_eq!(rebuilt, original);
    }

    #[test]
    fn borrow_media_keeps_template_ids() {
        let dir = std::env::temp_dir().join(format!("dava-craft-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::create_dir_all(dir.join("Data/WwiseSound/en")).unwrap();
        fs::write(dir.join("Data/WwiseSound/cn").join(BANK_FILE), dvpl::pack(&synth_bank(&[wav_media(100, 1), wav_media(50, 1)])).unwrap()).unwrap();
        fs::write(dir.join("Data/WwiseSound/en").join(BANK_FILE), dvpl::pack(&synth_bank(&[wav_media(90, 9), wav_media(60, 9)])).unwrap()).unwrap();
        let root = dir.to_string_lossy().to_string();
        let slots = voice_craft_slots(root.clone(), "cn".into()).unwrap();
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].id, 1000);

        let built = build_with_edits(
            Path::new(&root),
            "cn",
            &[CraftEditDto { index: 0, kind: "lang".into(), source: "en".into() }],
        )
        .unwrap();
        let bank = parse_bank(&built).unwrap();
        assert_eq!(bank.entries[0].id, 1000);
        assert_eq!(bank.medias[0], wav_media(90, 9));
        assert_eq!(bank.medias[1], wav_media(50, 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_non_wave_media() {
        let dir = std::env::temp_dir().join(format!("dava-craft-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::write(dir.join("Data/WwiseSound/cn").join(BANK_FILE), dvpl::pack(&synth_bank(&[wav_media(100, 1)])).unwrap()).unwrap();
        let bad = dir.join("bad.bin");
        let mut f = fs::File::create(&bad).unwrap();
        f.write_all(b"NOTAWAVE").unwrap();
        drop(f);
        let err = build_with_edits(
            &dir,
            "cn",
            &[CraftEditDto { index: 0, kind: "wem".into(), source: bad.to_string_lossy().to_string() }],
        )
        .unwrap_err();
        assert!(err.to_string().contains("RIFF"), "unexpected: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_writes_dvpl_with_backup() {
        let dir = std::env::temp_dir().join(format!("dava-craft-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::write(dir.join("Data/WwiseSound/cn").join(BANK_FILE), dvpl::pack(&synth_bank(&[wav_media(100, 1)])).unwrap()).unwrap();
        let root = dir.to_string_lossy().to_string();
        let msg = install_at(
            &dir,
            "cn",
            &[CraftEditDto { index: 0, kind: "lang".into(), source: "cn".into() }],
        )
        .unwrap();
        assert!(msg.contains("备份"));
        let raw = fs::read(dir.join("Data/WwiseSound/cn").join(BANK_FILE)).unwrap();
        let data = dvpl::unpack(&raw).unwrap();
        assert_eq!(data, synth_bank(&[wav_media(100, 1)]));
        let backups = crate::commands::voice::voice_backups(root.clone()).unwrap();
        assert_eq!(backups.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_pcm_wav_is_rejected_for_a_vorbis_template_slot() {
        let dir = std::env::temp_dir().join(format!("dava-craft-pcm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::write(dir.join("Data/WwiseSound/cn").join(BANK_FILE), dvpl::pack(&synth_bank(&[wav_media(100, 1)])).unwrap()).unwrap();
        let candidate = dir.join("plain.wav");
        let mut pcm = wav_media(100, 1);
        pcm[20..22].copy_from_slice(&1u16.to_le_bytes());
        fs::write(&candidate, pcm).unwrap();
        let err = build_with_edits(
            &dir,
            "cn",
            &[CraftEditDto { index: 0, kind: "wem".into(), source: candidate.to_string_lossy().to_string() }],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("不一致"), "unexpected error: {err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
