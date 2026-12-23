//! One-way DVPL unpacking: scan `.dvpl` files and export their raw payloads.
//!
//! This is a read-only export tool — it never writes back into the game
//! directory, so it does not need the "game must be closed" guard.

use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const FOOTER_LEN: usize = 20;

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DvplFileDto {
    pub path: String,
    pub rel: String,
    pub size: u64,
    pub ctype: u32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ScanDto {
    pub kind: String,
    pub root: String,
    pub files: Vec<DvplFileDto>,
    pub total_size: u64,
    pub types: BTreeMap<String, usize>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct FailedDto {
    pub rel: String,
    pub error: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct UnpackSummaryDto {
    pub out_dir: String,
    pub ok: usize,
    pub failed: Vec<FailedDto>,
    pub bytes: u64,
    pub cancelled: bool,
    pub conflicts: Vec<String>,
    pub total: usize,
}

/// Read the `compress_type` field from the 20-byte DVPL footer.
fn footer_type(path: &Path) -> u32 {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(_) => return u32::MAX,
    };
    let len = match file.metadata() {
        Ok(meta) => meta.len(),
        Err(_) => return u32::MAX,
    };
    if len < FOOTER_LEN as u64 {
        return u32::MAX;
    }
    if file.seek(SeekFrom::End(-(FOOTER_LEN as i64))).is_err() {
        return u32::MAX;
    }
    let mut footer = [0u8; FOOTER_LEN];
    if file.read_exact(&mut footer).is_err() {
        return u32::MAX;
    }
    if &footer[16..20] != b"DVPL" {
        return u32::MAX;
    }
    u32::from_le_bytes(footer[12..16].try_into().unwrap())
}

fn is_dvpl(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("dvpl"))
        .unwrap_or(false)
}

fn walk(dir: &Path, base: &Path, list: &mut Vec<DvplFileDto>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|err| format!("无法读取目录 {}：{err}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, base, list)?;
        } else if is_dvpl(&path) {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            list.push(DvplFileDto {
                path: path.to_string_lossy().into_owned(),
                rel,
                size,
                ctype: footer_type(&path),
            });
        }
    }
    Ok(())
}

fn scan_path(path: &Path) -> Result<ScanDto, String> {
    if !path.exists() {
        return Err(format!("路径不存在：{}", path.display()));
    }
    let mut files = Vec::new();
    let kind;
    if path.is_dir() {
        kind = "dir".to_string();
        let base = path.to_path_buf();
        walk(path, &base, &mut files)?;
    } else {
        if !is_dvpl(path) {
            return Err("不是 .dvpl 文件。".to_string());
        }
        kind = "file".to_string();
        let rel = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        files.push(DvplFileDto {
            path: path.to_string_lossy().into_owned(),
            rel,
            size,
            ctype: footer_type(path),
        });
    }

    let mut types: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_size = 0u64;
    for file in &files {
        total_size += file.size;
        let key = if file.ctype == u32::MAX {
            "invalid".to_string()
        } else {
            file.ctype.to_string()
        };
        *types.entry(key).or_insert(0) += 1;
    }

    Ok(ScanDto {
        kind,
        root: path.to_string_lossy().into_owned(),
        files,
        total_size,
        types,
    })
}

/// Relative output path: drop the trailing `.dvpl`, fall back to `.unpacked`.
fn output_rel(rel: &str) -> String {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".dvpl") {
        rel[..rel.len() - 5].to_string()
    } else {
        format!("{rel}.unpacked")
    }
}

fn unpack_one(src: &Path, dst: &Path, overwrite: bool) -> Result<u64, String> {
    let data = dvpl::open(src).map_err(|err| format!("{err}"))?;
    if dst.exists() && !overwrite {
        return Err("目标文件已存在（未启用覆盖）".into());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("无法创建输出目录：{err}"))?;
    }
    if overwrite && dst.is_file() {
        resourcefs::backup_file(dst).map_err(|err| format!("无法备份 {}：{err}", dst.display()))?;
    }
    resourcefs::write_atomic(dst, &data).map_err(|err| format!("无法写入 {}：{err}", dst.display()))?;
    Ok(data.len() as u64)
}

#[tauri::command(async)]
pub fn dvpl_scan(path: String) -> Result<ScanDto, String> {
    scan_path(Path::new(&path))
}

/// 拆解进度事件载荷（前端监听 "unpack-progress"）。
#[derive(Clone, Serialize)]
pub struct ProgressPayload {
    pub done: usize,
    pub total: usize,
    pub rel: String,
}

/// 执行拆解（纯逻辑，供命令层与测试共用）；每处理一个文件回调一次进度。
fn unpack_scan(
    scan: &ScanDto,
    out_dir: &str,
    overwrite: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&str),
) -> Result<UnpackSummaryDto, String> {
    let out_root = PathBuf::from(out_dir);
    if !out_root.exists() {
        std::fs::create_dir_all(&out_root).map_err(|err| format!("无法创建输出目录：{err}"))?;
    }
    if !out_root.is_dir() {
        return Err(format!("输出位置不是文件夹：{}", out_root.display()));
    }

    let jobs: Vec<(&DvplFileDto, PathBuf)> = scan.files.iter().map(|file| {
        let rel_out = output_rel(&file.rel);
        let dst = out_root.join(rel_out.replace('/', std::path::MAIN_SEPARATOR_STR));
        (file, dst)
    }).collect();
    let conflicts: Vec<String> = jobs.iter()
        .filter(|(_, dst)| dst.exists())
        .map(|(file, _)| file.rel.clone())
        .collect();
    if !overwrite && !conflicts.is_empty() {
        return Ok(UnpackSummaryDto {
            out_dir: out_root.to_string_lossy().into_owned(),
            ok: 0, failed: Vec::new(), bytes: 0, cancelled: false, conflicts, total: jobs.len(),
        });
    }

    let mut ok = 0usize;
    let mut failed = Vec::new();
    let mut bytes = 0u64;
    let mut cancelled = false;
    for (file, dst) in &jobs {
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        match unpack_one(Path::new(&file.path), dst, overwrite) {
            Ok(size) => {
                ok += 1;
                bytes += size;
            }
            Err(error) => failed.push(FailedDto {
                rel: file.rel.clone(),
                error,
            }),
        }
        progress(&file.rel);
    }

    Ok(UnpackSummaryDto {
        out_dir: out_root.to_string_lossy().into_owned(),
        ok,
        failed,
        bytes,
        cancelled,
        conflicts: Vec::new(),
        total: jobs.len(),
    })
}

#[tauri::command(async)]
pub fn dvpl_unpack_files(
    app: tauri::AppHandle,
    src: String,
    out_dir: String,
    overwrite: Option<bool>,
    state: tauri::State<'_, crate::AppState>,
) -> Result<UnpackSummaryDto, String> {
    use tauri::Emitter;
    let source = Path::new(&src);
    let scan = scan_path(source)?;
    if scan.files.is_empty() {
        return Err("没有找到 .dvpl 文件。".to_string());
    }
    let total = scan.files.len();
    state.unpack_cancel.store(false, Ordering::SeqCst);
    // 节流：最多发 ~100 次事件，避免大批量时刷爆 IPC。
    let step = (total / 100).max(1);
    let _ = app.emit(
        "unpack-progress",
        ProgressPayload { done: 0, total, rel: String::new() },
    );
    let mut done = 0usize;
    unpack_scan(&scan, &out_dir, overwrite.unwrap_or(false), &state.unpack_cancel, |rel| {
        done += 1;
        if done % step == 0 || done == total {
            let _ = app.emit(
                "unpack-progress",
                ProgressPayload { done, total, rel: rel.to_string() },
            );
        }
    })
}

#[tauri::command(async)]
pub fn dvpl_unpack_cancel(state: tauri::State<'_, crate::AppState>) -> Result<(), String> {
    state.unpack_cancel.store(true, Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dava-unpack-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scan_and_unpack_directory() {
        let root = temp_dir("scan");
        std::fs::create_dir_all(root.join("Configs")).unwrap();
        std::fs::write(root.join("a.yaml.dvpl"), dvpl::pack(b"key: value\n").unwrap()).unwrap();
        std::fs::write(root.join("Configs/b.xml.dvpl"), dvpl::pack(b"<root/>").unwrap()).unwrap();

        let scan = scan_path(&root).expect("scan");
        assert_eq!(scan.kind, "dir");
        assert_eq!(scan.files.len(), 2);
        // Tiny payloads may stay stored (type 0) instead of compressing; both
        // are legitimate wire types and must be reported as such.
        assert!(scan.files.iter().all(|f| f.ctype == 0 || f.ctype == 2));

        let out = root.join("out");
        let cancel = AtomicBool::new(false);
        let summary = unpack_scan(&scan, out.to_string_lossy().as_ref(), false, &cancel, |_| {}).expect("unpack");
        assert_eq!(summary.ok, 2);
        assert!(summary.failed.is_empty());
        assert_eq!(std::fs::read(out.join("a.yaml")).unwrap(), b"key: value\n");
        assert_eq!(std::fs::read(out.join("Configs/b.xml")).unwrap(), b"<root/>");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_non_dvpl_file() {
        let root = temp_dir("reject");
        let file = root.join("note.txt");
        std::fs::write(&file, b"hello").unwrap();
        assert!(scan_path(&file).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn footer_type_handles_short_files() {
        let root = temp_dir("short");
        let file = root.join("tiny.dvpl");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(footer_type(&file), u32::MAX);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_to_overwrite_without_explicit_opt_in_and_keeps_backup() {
        let root = temp_dir("conflict");
        std::fs::write(root.join("a.yaml.dvpl"), dvpl::pack(b"new-content").unwrap()).unwrap();
        let scan = scan_path(&root).expect("scan");
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("a.yaml"), b"user-content").unwrap();
        let cancel = AtomicBool::new(false);

        let summary = unpack_scan(&scan, out.to_string_lossy().as_ref(), false, &cancel, |_| {}).expect("plan");
        assert_eq!(summary.ok, 0);
        assert_eq!(summary.conflicts, ["a.yaml.dvpl"]);
        assert_eq!(std::fs::read(out.join("a.yaml")).unwrap(), b"user-content");

        let summary = unpack_scan(&scan, out.to_string_lossy().as_ref(), true, &cancel, |_| {}).expect("overwrite");
        assert_eq!(summary.ok, 1);
        assert_eq!(std::fs::read(out.join("a.yaml")).unwrap(), b"new-content");
        let backups: Vec<PathBuf> = std::fs::read_dir(&out).unwrap().flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().map(|name| name.to_string_lossy().contains(".bak_")).unwrap_or(false))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(&backups[0]).unwrap(), b"user-content");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancellation_stops_before_the_next_file() {
        let root = temp_dir("cancel");
        std::fs::write(root.join("a.yaml.dvpl"), dvpl::pack(b"a").unwrap()).unwrap();
        std::fs::write(root.join("b.yaml.dvpl"), dvpl::pack(b"b").unwrap()).unwrap();
        let scan = scan_path(&root).expect("scan");
        let out = root.join("out");
        let cancel = AtomicBool::new(true);
        let summary = unpack_scan(&scan, out.to_string_lossy().as_ref(), false, &cancel, |_| {}).expect("unpack");
        assert!(summary.cancelled);
        assert_eq!(summary.ok, 0);
        assert!(!out.join("a.yaml").exists());
        assert!(!out.join("b.yaml").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
