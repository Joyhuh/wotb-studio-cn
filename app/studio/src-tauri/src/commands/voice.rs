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

/// Language directory names come from UI input; keep them to one harmless
/// path component and reject separators, dots and drive prefixes.
pub(crate) fn validate_lang(lang: &str) -> Result<(), String> {
    let valid = !lang.is_empty()
        && lang.len() <= 16
        && lang.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        Err(format!("无效的语言代码：{lang}"))
    }
}

fn bank_path(root: &Path, lang: &str) -> PathBuf {
    wwise_root(root).join(lang).join(BANK_FILE)
}

fn require_stopped() -> Result<(), String> {
    crate::commands::runtime::ensure_game_stopped()
}

/// All backups for `path`, sorted by numeric `(millisecond stamp, sequence)`.
/// Older releases used seconds without a sequence; those parse fine and sort
/// before newer backups.
pub(crate) fn backup_entries(path: &Path) -> Vec<(u64, u32, PathBuf)> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}.bak_", name.to_string_lossy());
    let Ok(reader) = fs::read_dir(parent) else { return Vec::new(); };
    let mut entries = Vec::new();
    for entry in reader.flatten() {
        if !entry.file_type().map(|kind| kind.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(&prefix) else { continue; };
        let mut parts = rest.split('_');
        let Some(stamp) = parts.next().and_then(|value| value.parse::<u64>().ok()) else { continue; };
        let sequence = parts.next().and_then(|value| value.parse::<u32>().ok()).unwrap_or(0);
        entries.push((stamp, sequence, entry.path()));
    }
    entries.sort_by_key(|(stamp, sequence, _)| (*stamp, *sequence));
    entries
}

/// The oldest backup is the original version of the file: every write first
/// copies the previous content and pruning always keeps this entry.
pub(crate) fn original_backup(path: &Path) -> Option<PathBuf> {
    backup_entries(path).into_iter().next().map(|(_, _, path)| path)
}

pub(crate) fn count_backups(path: &Path) -> usize {
    backup_entries(path).len()
}

/// Whether the current file differs from its original (oldest) backup.
pub(crate) fn differs_from_backup(path: &Path) -> bool {
    let Some(backup) = original_backup(path) else {
        return false;
    };
    match (fs::read(path), fs::read(&backup)) {
        (Ok(current), Ok(saved)) => current != saved,
        _ => true,
    }
}

pub(crate) fn backup_file(path: &Path) -> Result<PathBuf> {
    resourcefs::backup_file(path).with_context(|| format!("无法备份 {}", path.display()))
}

/// 解析 Wwise bank 的版本号（BKHD chunk 内的 version 字段）。
#[cfg(test)]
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

#[command(async)]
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
    validate_lang(target_lang)?;
    validate_lang(source_lang)?;
    if target_lang == source_lang {
        return Err("源语音和目标语言相同，无需替换".into());
    }
    let source = bank_path(root, source_lang);
    if !source.is_file() {
        return Err(format!("源语音不存在：{}", source.display()));
    }
    // Never install a malformed or incompatible bank just because its first
    // bytes look like BKHD. Parse and validate before touching the target.
    let raw = fs::read(&source).map_err(|e| format!("无法读取源语音：{e}"))?;
    let data = dvpl::unpack(&raw).map_err(|e| format!("源语音包解包失败：{e}"))?;
    super::voice_craft::validate_bank(&data)
        .map_err(|e| format!("源语音包不是有效的 Wwise bank：{e}"))?;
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

#[command(async)]
pub fn voice_switch(root: String, target_lang: String, source_lang: String) -> Result<String, String> {
    require_stopped()?;
    switch_at(Path::new(&root), &target_lang, &source_lang)
}

fn import_at(root: &Path, target_lang: &str, bnk_path: &Path) -> Result<String, String> {
    validate_lang(target_lang)?;
    let data = fs::read(bnk_path).map_err(|e| format!("无法读取语音文件：{e}"))?;
    super::voice_craft::validate_bank(&data).map_err(|e| format!("语音包无效：{e}"))?;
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

#[command(async)]
pub fn voice_import(root: String, target_lang: String, bnk_path: String) -> Result<String, String> {
    require_stopped()?;
    import_at(Path::new(&root), &target_lang, Path::new(&bnk_path))
}

#[command(async)]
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
        for (stamp, _sequence, backup) in backup_entries(&dir.join(BANK_FILE)) {
            let name = backup.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let size = fs::metadata(&backup).map(|m| m.len()).unwrap_or(0);
            out.push(VoiceBackupDto {
                label: lang_label(&lang),
                lang: lang.clone(),
                file: name,
                size,
                stamp,
            });
        }
    }
    out.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| b.file.cmp(&a.file)).then_with(|| b.lang.cmp(&a.lang)));
    Ok(out)
}

/// 每个语言保留最早的原版备份和最近 `keep - 1` 份备份，其余删除；返回删除数量。
#[tauri::command(async)]
pub fn voice_backups_prune(root: String, keep: u32) -> Result<usize, String> {
    let base = wwise_root(Path::new(&root));
    let keep = keep.max(1) as usize;
    let Ok(reader) = fs::read_dir(&base) else {
        return Ok(0);
    };
    let mut removed = 0usize;
    for entry in reader.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let backups = backup_entries(&entry.path().join(BANK_FILE));
        if backups.len() <= keep {
            continue;
        }
        // Keep the oldest (original) entry and the newest keep - 1 entries.
        let remove_end = backups.len() - (keep - 1);
        for (_, _, path) in backups.iter().take(remove_end).skip(1) {
            fs::remove_file(path).map_err(|e| format!("无法删除 {}：{e}", path.display()))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn restore_at(root: &Path, target_lang: &str, file: Option<&str>) -> Result<String, String> {
    validate_lang(target_lang)?;
    let target = bank_path(root, target_lang);
    let dir = wwise_root(root).join(target_lang);
    if !dir.is_dir() {
        return Err(format!("语言目录不存在：{}", dir.display()));
    }
    let entries = backup_entries(&target);
    let backup = match file {
        Some(name) => entries
            .iter()
            .find(|(_, _, path)| path.file_name().map(|n| n.to_string_lossy().as_ref() == name).unwrap_or(false))
            .map(|(_, _, path)| path.clone())
            .ok_or_else(|| format!("未找到备份 {name}"))?,
        // None means "restore the original", i.e. the oldest backup.
        None => entries.first().map(|(_, _, path)| path.clone())
            .ok_or_else(|| format!("{}语音没有可恢复的备份", lang_label(target_lang)))?,
    };
    let same = match (fs::read(&target), fs::read(&backup)) {
        (Ok(current), Ok(saved)) => current == saved,
        _ => false,
    };
    if !same {
        if target.is_file() { backup_file(&target).map_err(|e| format!("{e:#}"))?; }
        resourcefs::copy_atomic(&backup, &target).map_err(|e| format!("无法恢复语音文件：{e}"))?;
    }
    Ok(format!(
        "已恢复{}语音备份 {}",
        lang_label(target_lang),
        backup.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
    ))
}

#[command(async)]
pub fn voice_restore(root: String, target_lang: String) -> Result<String, String> {
    require_stopped()?;
    restore_at(Path::new(&root), &target_lang, None)
}

#[command(async)]
pub fn voice_restore_backup(root: String, target_lang: String, file: String) -> Result<String, String> {
    require_stopped()?;
    restore_at(Path::new(&root), &target_lang, Some(&file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_bank(version: u32, payload: &[u8]) -> Vec<u8> {
        let mut didx = Vec::new();
        didx.extend_from_slice(&1000u32.to_le_bytes());
        didx.extend_from_slice(&0u32.to_le_bytes());
        didx.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        let mut data = Vec::new();
        data.extend_from_slice(b"BKHD");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(&version.to_le_bytes());
        data.extend_from_slice(b"DIDX");
        data.extend_from_slice(&(didx.len() as u32).to_le_bytes());
        data.extend_from_slice(&didx);
        data.extend_from_slice(b"DATA");
        data.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        data.extend_from_slice(payload);
        data.extend_from_slice(b"HIRC");
        data.extend_from_slice(&0u32.to_le_bytes());
        data
    }

    fn temp_bank(dir: &Path, version: u32, payload: &[u8]) {
        fs::write(dir.join(BANK_FILE), dvpl::pack(&raw_bank(version, payload)).unwrap()).unwrap();
    }

    fn bank_contains(path: &Path, needle: &[u8]) -> bool {
        dvpl::open(path).unwrap().windows(needle.len()).any(|window| window == needle)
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
        assert!(bytes.windows(b"EN-VOICE".len()).any(|window| window == b"EN-VOICE"));

        let backups = voice_backups(root.clone()).unwrap();
        assert_eq!(backups.len(), 1);
        let restored = restore_at(Path::new(&root), "cn", None).unwrap();
        assert!(restored.contains("已恢复"));
        assert!(bank_contains(&cn_bank, b"CN-VOICE"));
        assert!(!bank_contains(&cn_bank, b"EN-VOICE"));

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
        fs::write(&source, raw_bank(134, b"NEW")).unwrap();
        let err = import_at(&dir, "cn", &source).unwrap_err();
        assert!(err.contains("134"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_original_and_specific_backup_after_multiple_switches() {
        let dir = std::env::temp_dir().join(format!("dava-voice-multi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Data/WwiseSound/cn")).unwrap();
        fs::create_dir_all(dir.join("Data/WwiseSound/en")).unwrap();
        fs::create_dir_all(dir.join("Data/WwiseSound/de")).unwrap();
        temp_bank(&dir.join("Data/WwiseSound/cn"), 135, b"CN-VOICE");
        temp_bank(&dir.join("Data/WwiseSound/en"), 135, b"EN-VOICE");
        temp_bank(&dir.join("Data/WwiseSound/de"), 135, b"DE-VOICE");
        let root = dir.to_string_lossy().to_string();
        let cn_bank = dir.join("Data/WwiseSound/cn").join(BANK_FILE);

        switch_at(Path::new(&root), "cn", "en").unwrap();
        switch_at(Path::new(&root), "cn", "de").unwrap();
        assert!(bank_contains(&cn_bank, b"DE-VOICE"));
        let entries = backup_entries(&cn_bank);
        assert_eq!(entries.len(), 2);

        // Restoring "original" must bring back CN, not the intermediate EN file.
        restore_at(Path::new(&root), "cn", None).unwrap();
        assert!(bank_contains(&cn_bank, b"CN-VOICE"));
        let banks = voice_list(root.clone()).unwrap();
        let cn = banks.iter().find(|bank| bank.lang == "cn").unwrap();
        assert!(!cn.modified, "original content must be reported as unmodified");

        // Back up the restored CN state, then restore the specific EN backup.
        switch_at(Path::new(&root), "cn", "de").unwrap();
        let current_entries = backup_entries(&cn_bank);
        let en_backup = current_entries
            .iter()
            .find(|(_, _, path)| path.file_name().map(|name| name.to_string_lossy().contains("bak_")).unwrap_or(false)
                && fs::read(path).map(|bytes| dvpl::unpack(&bytes).map(|raw| raw.windows(b"EN-VOICE".len()).any(|w| w == b"EN-VOICE")).unwrap_or(false)).unwrap_or(false))
            .expect("EN backup should exist");
        let en_name = en_backup.2.file_name().unwrap().to_string_lossy().to_string();
        restore_at(Path::new(&root), "cn", Some(&en_name)).unwrap();
        assert!(bank_contains(&cn_bank, b"EN-VOICE"));
        // The oldest backup is still the true original CN content.
        let oldest = backup_entries(&cn_bank).into_iter().next().unwrap().2;
        let raw = dvpl::unpack(&fs::read(oldest).unwrap()).unwrap();
        assert!(raw.windows(b"CN-VOICE".len()).any(|w| w == b"CN-VOICE"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_entries_sort_numerically_including_sequences() {
        let dir = tempfile::tempdir().unwrap();
        let bank = dir.path().join(BANK_FILE);
        fs::write(&bank, b"current").unwrap();
        for suffix in ["1000", "1000_10", "1000_2", "1000_1", "999_7", "1001"] {
            fs::write(dir.path().join(format!("{BANK_FILE}.bak_{suffix}")), suffix).unwrap();
        }
        let keys: Vec<(u64, u32)> = backup_entries(&bank).into_iter().map(|(stamp, seq, _)| (stamp, seq)).collect();
        assert_eq!(keys, [(999, 7), (1000, 0), (1000, 1), (1000, 2), (1000, 10), (1001, 0)]);
    }
}
