//! 乘员语音包管理（WwiseSound）：列出/切换/导入/备份/恢复 `voiceover_crew.bnk.dvpl`。
//!
//! 游戏把每种语言的乘员语音放在 `Data/WwiseSound/<lang>/voiceover_crew.bnk.dvpl`，
//! 客户端按界面语言加载对应目录。把其他语言的 bank 复制到当前语言目录即可换语音。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use tauri::command;

/// 语音 bank 文件名（所有语言一致）。
const BANK_FILE: &str = "voiceover_crew.bnk.dvpl";
/// 当前游戏使用的 Wwise bank 版本（版本不匹配的 bank 不能安全替换）。
const WWISE_VERSION: u32 = 135;

#[derive(Serialize, Clone)]
pub struct VoiceBankDto {
    pub lang: String,
    pub label: String,
    pub size: u64,
    pub modified: bool,
    pub backups: usize,
}

#[derive(Serialize, Clone)]
pub struct VoiceBackupDto {
    pub lang: String,
    pub label: String,
    pub file: String,
    pub size: u64,
    pub stamp: u64,
}

pub(crate) fn lang_label(lang: &str) -> String {
    match lang {
        "en" => "英语".into(),
        "cn" => "中文".into(),
        "ru" => "俄语".into(),
        "de" => "德语".into(),
        "fr" => "法语".into(),
        "ja" => "日语".into(),
        "ko" => "韩语".into(),
        "es" => "西班牙语".into(),
        "it" => "意大利语".into(),
        "pl" => "波兰语".into(),
        "cs" => "捷克语".into(),
        "fi" => "芬兰语".into(),
        "sv" => "瑞典语".into(),
        "tr" => "土耳其语".into(),
        "uk" => "乌克兰语".into(),
        "vi" => "越南语".into(),
        "th" => "泰语".into(),
        "en_gb" => "英式英语".into(),
        "arb" => "阿拉伯语".into(),
        "gup" => "澳式英语".into(),
        other => other.to_string(),
    }
}

fn wwise_root(root: &Path) -> PathBuf {
    root.join("Data").join("WwiseSound")
}

fn bank_path(root: &Path, lang: &str) -> PathBuf {
    wwise_root(root).join(lang).join(BANK_FILE)
}

fn require_stopped() -> Result<(), String> {
    if crate::commands::runtime::is_game_running() {
        Err("请先关闭《坦克世界闪击战》再替换语音包。".into())
    } else {
        Ok(())
    }
}

fn backup_prefix(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| format!("{}.bak_", name.to_string_lossy()))
}

fn count_backups(path: &Path) -> usize {
    let (Some(parent), Some(prefix)) = (path.parent(), backup_prefix(path)) else {
        return 0;
    };
    fs::read_dir(parent)
        .map(|rd| {
            rd.flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
                .count()
        })
        .unwrap_or(0)
}

/// 最新一份备份（按时间戳取最大）。
pub(crate) fn latest_backup(path: &Path) -> Option<PathBuf> {
    let (parent, prefix) = (path.parent()?, backup_prefix(path)?);
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in fs::read_dir(parent).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let stamp = rest
            .split('_')
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if best.as_ref().map(|(current, _)| stamp >= *current).unwrap_or(true) {
            best = Some((stamp, entry.path()));
        }
    }
    best.map(|(_, path)| path)
}

/// 当前 bank 与最新备份内容是否不同（恢复原版后应判为「未替换」）。
pub(crate) fn differs_from_backup(path: &Path) -> bool {
    let Some(backup) = latest_backup(path) else {
        return false;
    };
    match (fs::read(path), fs::read(&backup)) {
        (Ok(current), Ok(saved)) => current != saved,
        _ => true,
    }
}

pub(crate) fn backup_file(path: &Path) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut candidate = PathBuf::from(format!("{}.bak_{stamp}", path.display()));
    let mut attempt = 1u32;
    while candidate.exists() {
        candidate = PathBuf::from(format!("{}.bak_{stamp}_{attempt}", path.display()));
        attempt += 1;
    }
    fs::copy(path, &candidate).with_context(|| format!("无法备份 {}", path.display()))?;
    Ok(candidate)
}

/// 解析 Wwise bank 的版本号（BKHD chunk 内的 version 字段）。
fn bank_version(data: &[u8]) -> Option<u32> {
    if data.len() < 12 || &data[0..4] != b"BKHD" {
        return None;
    }
    let size = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
    if size < 4 || data.len() < 12 {
        return None;
    }
    Some(u32::from_le_bytes(data[8..12].try_into().ok()?))
}

#[command]
pub fn voice_list(root: String) -> Result<Vec<VoiceBankDto>, String> {
    let base = wwise_root(Path::new(&root));
    let mut out = Vec::new();
    let Ok(reader) = fs::read_dir(&base) else {
        return Ok(out);
    };
    for entry in reader.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let lang = entry.file_name().to_string_lossy().to_string();
        let path = entry.path().join(BANK_FILE);
        if !path.is_file() {
            continue;
        }
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let backups = count_backups(&path);
        out.push(VoiceBankDto {
            label: lang_label(&lang),
            lang,
            size,
            modified: backups > 0 && differs_from_backup(&path),
            backups,
        });
    }
    out.sort_by(|a, b| a.lang.cmp(&b.lang));
    Ok(out)
}

fn switch_at(root: &Path, target_lang: &str, source_lang: &str) -> Result<String, String> {
    if target_lang == source_lang {
        return Err("源语音和目标语言相同，无需替换".into());
    }
    let source = bank_path(root, source_lang);
    if !source.is_file() {
        return Err(format!("源语音不存在：{}", source.display()));
    }
    let target = bank_path(root, target_lang);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建目录：{e}"))?;
    }
    let backup = if target.is_file() {
        Some(backup_file(&target).map_err(|e| format!("{e:#}"))?)
    } else {
        None
    };
    resourcefs::copy_atomic(&source, &target).map_err(|e| format!("无法写入语音文件：{e}"))?;
    Ok(match backup {
        Some(path) => format!(
            "已用{}语音替换{}语音（原文件备份为 {}）",
            lang_label(source_lang),
            lang_label(target_lang),
            path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        ),
        None => format!("已用{}语音替换{}语音", lang_label(source_lang), lang_label(target_lang)),
    })
}

#[command]
pub fn voice_switch(root: String, target_lang: String, source_lang: String) -> Result<String, String> {
    require_stopped()?;
    switch_at(Path::new(&root), &target_lang, &source_lang)
}

fn import_at(root: &Path, target_lang: &str, bnk_path: &Path) -> Result<String, String> {
    let data = fs::read(bnk_path).map_err(|e| format!("无法读取语音文件：{e}"))?;
    match bank_version(&data) {
        Some(version) if version == WWISE_VERSION => {}
        Some(version) => return Err(format!("语音包 bank 版本为 {version}，游戏需要 {WWISE_VERSION}，不能直接使用")),
        None => return Err("不是有效的 Wwise bank 文件（缺少 BKHD 头）".into()),
    }
    let packed = dvpl::pack(&data).map_err(|e| format!("无法封装 DVPL：{e}"))?;
    let target = bank_path(root, target_lang);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建目录：{e}"))?;
    }
    let backup = if target.is_file() {
        Some(backup_file(&target).map_err(|e| format!("{e:#}"))?)
    } else {
        None
    };
    resourcefs::write_atomic(&target, &packed).map_err(|e| format!("无法写入语音文件：{e}"))?;
    Ok(match backup {
        Some(path) => format!(
            "语音包已导入到{}文件（原文件备份为 {}）",
            lang_label(target_lang),
            path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
        ),
        None => format!("语音包已导入到{}文件", lang_label(target_lang)),
    })
}

#[command]
pub fn voice_import(root: String, target_lang: String, bnk_path: String) -> Result<String, String> {
    require_stopped()?;
    import_at(Path::new(&root), &target_lang, Path::new(&bnk_path))
}

#[command]
pub fn voice_backups(root: String) -> Result<Vec<VoiceBackupDto>, String> {
    let base = wwise_root(Path::new(&root));
    let mut out = Vec::new();
    let Ok(reader) = fs::read_dir(&base) else {
        return Ok(out);
    };
    for entry in reader.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let lang = entry.file_name().to_string_lossy().to_string();
        let dir = entry.path();
        let prefix = format!("{BANK_FILE}.bak_");
        let Ok(files) = fs::read_dir(&dir) else { continue };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().to_string();
            if !name.starts_with(&prefix) {
                continue;
            }
            let size = file.metadata().map(|m| m.len()).unwrap_or(0);
            let stamp = name
                .rsplit_once(".bak_")
                .and_then(|(_, tail)| tail.split('_').next())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            out.push(VoiceBackupDto {
                label: lang_label(&lang),
                lang: lang.clone(),
                file: name,
                size,
                stamp,
            });
        }
    }
    out.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    Ok(out)
}

/// 每个语言只保留最近 `keep` 份备份，其余删除；返回删除数量。
#[tauri::command]
pub fn voice_backups_prune(root: String, keep: u32) -> Result<usize, String> {
    let base = wwise_root(Path::new(&root));
    let keep = keep.max(1) as usize;
    let prefix = format!("{BANK_FILE}.bak_");
    let Ok(reader) = fs::read_dir(&base) else {
        return Ok(0);
    };
    let mut removed = 0usize;
    for entry in reader.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(entry.path()) else { continue };
        let mut backups: Vec<(u64, PathBuf)> = files
            .flatten()
            .filter(|f| f.file_name().to_string_lossy().starts_with(&prefix))
            .map(|f| {
                let name = f.file_name().to_string_lossy().to_string();
                let stamp = name
                    .rsplit_once(".bak_")
                    .and_then(|(_, tail)| tail.split('_').next())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                (stamp, f.path())
            })
            .collect();
        backups.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, path) in backups.iter().skip(keep) {
            fs::remove_file(path).map_err(|e| format!("无法删除 {}：{e}", path.display()))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn restore_at(root: &Path, target_lang: &str) -> Result<String, String> {
    let dir = wwise_root(root).join(target_lang);
    let prefix = format!("{BANK_FILE}.bak_");
    let mut latest: Option<(u64, PathBuf)> = None;
    let Ok(reader) = fs::read_dir(&dir) else {
        return Err(format!("语言目录不存在：{}", dir.display()));
    };
    for file in reader.flatten() {
        let name = file.file_name().to_string_lossy().to_string();
        if !name.starts_with(&prefix) {
            continue;
        }
        let stamp = name
            .rsplit_once(".bak_")
            .and_then(|(_, tail)| tail.split('_').next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if latest.as_ref().map(|(best, _)| stamp > *best).unwrap_or(true) {
            latest = Some((stamp, file.path()));
        }
    }
    let Some((_, backup)) = latest else {
        return Err(format!("{}语音没有可恢复的备份", lang_label(target_lang)));
    };
    let target = bank_path(root, target_lang);
    resourcefs::copy_atomic(&backup, &target).map_err(|e| format!("无法恢复语音文件：{e}"))?;
    Ok(format!(
        "已恢复{}语音备份 {}",
        lang_label(target_lang),
        backup.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    ))
}

#[command]
pub fn voice_restore(root: String, target_lang: String) -> Result<String, String> {
    require_stopped()?;
    restore_at(Path::new(&root), &target_lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_bank(dir: &Path, version: u32, payload: &[u8]) {
        let mut data = Vec::new();
        data.extend_from_slice(b"BKHD");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&version.to_le_bytes());
        data.extend_from_slice(payload);
        fs::write(dir.join(BANK_FILE), dvpl::pack(&data).unwrap()).unwrap();
    }

    #[test]
    fn bank_version_is_parsed() {
        assert_eq!(bank_version(b"BKHD\x04\x00\x00\x00\x87\x00\x00\x00rest"), Some(135));
        assert_eq!(bank_version(b"XXXX"), None);
        assert_eq!(bank_version(b""), None);
    }

    #[test]
    fn list_switch_backup_restore_roundtrip() {
        let dir = std::env::temp_dir().join(format!("dava-voice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::create_dir_all(dir.join("Data/WwiseSound/en")).unwrap();
        temp_bank(&dir.join("Data/WwiseSound/cn"), 135, b"CN-VOICE");
        temp_bank(&dir.join("Data/WwiseSound/en"), 135, b"EN-VOICE");
        let root = dir.to_string_lossy().to_string();

        let banks = voice_list(root.clone()).unwrap();
        assert_eq!(banks.len(), 2);
        assert!(banks.iter().all(|b| !b.modified));

        let message = switch_at(Path::new(&root), "cn", "en").unwrap();
        assert!(message.contains("英语") && message.contains("中文"));
        let cn_bank = dir.join("Data/WwiseSound/cn").join(BANK_FILE);
        let bytes = dvpl::open(&cn_bank).unwrap();
        assert!(bytes.ends_with(b"EN-VOICE"));

        let backups = voice_backups(root.clone()).unwrap();
        assert_eq!(backups.len(), 1);
        let restored = restore_at(Path::new(&root), "cn").unwrap();
        assert!(restored.contains("已恢复"));
        let bytes = dvpl::open(&cn_bank).unwrap();
        assert!(bytes.ends_with(b"CN-VOICE"));

        // 恢复原版后，列表应重新判定为「未替换」。
        let banks = voice_list(root.clone()).unwrap();
        let cn = banks.iter().find(|bank| bank.lang == "cn").unwrap();
        assert!(!cn.modified, "restored bank should not be flagged as modified");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_rejects_wrong_version() {
        let dir = std::env::temp_dir().join(format!("dava-voice-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        temp_bank(&dir.join("Data/WwiseSound/cn"), 135, b"OLD");
        let source = dir.join("custom.bnk");
        temp_bank(&dir.join("."), 134, b"NEW");
        fs::rename(dir.join(BANK_FILE), &source).unwrap();
        let err = import_at(&dir, "cn", &source)
            .unwrap_err();
        assert!(err.contains("134"));
        let _ = fs::remove_dir_all(&dir);
    }
}
