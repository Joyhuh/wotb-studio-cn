use resourcefs::{DiskVfs, Vfs, VfsEntry};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::State;

use crate::AppState;

#[derive(Debug, Serialize, Deserialize)]
pub struct VfsEntryDto {
    pub path: String,
    pub is_dvpl: bool,
    pub size: u64,
}

impl From<VfsEntry> for VfsEntryDto {
    fn from(e: VfsEntry) -> Self {
        Self {
            path: e.path.to_string_lossy().into_owned(),
            is_dvpl: e.is_dvpl,
            size: e.size,
        }
    }
}

/// Open a game data directory, replacing any previously open VFS.
#[tauri::command(async)]
pub fn vfs_open(root: String, force: Option<bool>, state: State<AppState>) -> Result<(), String> {
    let root_path = Path::new(&root);
    if game::probe(root_path).is_none() {
        return Err("所选目录不是有效的游戏安装目录（需要 Data 目录以及 wotblitz.exe / TanksBlitz.exe）。".into());
    }
    let canonical_root = std::fs::canonicalize(root_path)
        .map_err(|e| format!("无法解析游戏目录 {}：{e}", root_path.display()))?;
    let data_root = canonical_root.join("Data");
    if !data_root.is_dir() {
        return Err(format!("Game Data directory not found: {}", data_root.display()));
    }
    let mut guard = state.vfs.lock().map_err(|_| "应用 VFS 状态异常，请重启工具。".to_string())?;
    if guard.as_ref().map(|vfs| vfs.is_dirty()).unwrap_or(false) && !force.unwrap_or(false) {
        return Err("当前还有未应用的暂存修改，已取消切换游戏目录。".into());
    }
    *guard = Some(DiskVfs::new(&data_root));
    *state.game_root.lock().map_err(|_| "应用状态异常，请重启工具。".to_string())? = Some(canonical_root);
    if state.runtime_root.lock().unwrap().is_none() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            *state.runtime_root.lock().unwrap() = Some(Path::new(&local).join("wotblitz").join("DAVAProject"));
        }
    }
    Ok(())
}

/// List virtual entries in the open VFS.
#[tauri::command(async)]
pub fn vfs_list(state: State<AppState>) -> Result<Vec<VfsEntryDto>, String> {
    let guard = state.vfs.lock().unwrap();
    match guard.as_ref() {
        Some(vfs) => Ok(vfs.list().into_iter().map(Into::into).collect()),
        None => Err("尚未打开游戏目录。".into()),
    }
}

/// Read a file from the open VFS (returns raw bytes).
#[tauri::command(async)]
pub fn vfs_read(vpath: String, state: State<AppState>) -> Result<tauri::ipc::Response, String> {
    let guard = state.vfs.lock().unwrap();
    match guard.as_ref() {
        Some(vfs) => vfs
            .read(Path::new(&vpath))
            .map(tauri::ipc::Response::new)
            .map_err(|e| e.to_string()),
        None => Err("尚未打开游戏目录。".into()),
    }
}

/// Stage a write in the open VFS (does not touch disk).
#[tauri::command(async)]
pub fn vfs_write(vpath: String, data: Vec<u8>, state: State<AppState>) -> Result<(), String> {
    let mut guard = state.vfs.lock().unwrap();
    match guard.as_mut() {
        Some(vfs) => vfs.write(Path::new(&vpath), data).map_err(|e| e.to_string()),
        None => Err("尚未打开游戏目录。".into()),
    }
}

/// Flush all staged writes to disk.
#[tauri::command(async)]
pub fn vfs_flush(state: State<AppState>) -> Result<(), String> {
    super::runtime::ensure_game_stopped()?;
    let mut guard = state.vfs.lock().unwrap();
    match guard.as_mut() {
        Some(vfs) => vfs.flush().map_err(|e| e.to_string()),
        None => Err("尚未打开游戏目录。".into()),
    }
}

/// Discard all staged writes.
#[tauri::command(async)]
pub fn vfs_discard(state: State<AppState>) -> Result<(), String> {
    let mut guard = state.vfs.lock().unwrap();
    match guard.as_mut() {
        Some(vfs) => { vfs.discard(); Ok(()) }
        None => Err("尚未打开游戏目录。".into()),
    }
}

/// Return true if there are unsaved staged writes.
#[tauri::command(async)]
pub fn vfs_is_dirty(state: State<AppState>) -> bool {
    let guard = state.vfs.lock().unwrap();
    guard.as_ref().map(|v| v.is_dirty()).unwrap_or(false)
}

/// List virtual paths with staged changes.
#[tauri::command(async)]
pub fn vfs_dirty_paths(state: State<AppState>) -> Vec<String> {
    let guard = state.vfs.lock().unwrap();
    guard
        .as_ref()
        .map(|vfs| {
            vfs.dirty_paths()
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Discard one staged virtual path without affecting other staged files.
#[tauri::command(async)]
pub fn vfs_discard_path(vpath: String, state: State<AppState>) -> Result<bool, String> {
    let mut guard = state.vfs.lock().unwrap();
    match guard.as_mut() {
        Some(vfs) => Ok(vfs.discard_path(Path::new(&vpath))),
        None => Err("尚未打开游戏目录。".into()),
    }
}

#[derive(Debug, Serialize)]
pub struct TextBackupDto {
    pub name: String,
    pub stamp: u64,
    pub seq: u32,
    pub size: u64,
    /// The oldest backup is the original version of the file.
    pub original: bool,
}

/// List the automatic backups of one resource's on-disk file, newest first.
#[tauri::command(async)]
pub fn vfs_backups(vpath: String, state: State<AppState>) -> Result<Vec<TextBackupDto>, String> {
    let guard = state.vfs.lock().map_err(|_| "应用 VFS 状态异常，请重启工具。".to_string())?;
    let vfs = guard.as_ref().ok_or_else(|| "尚未打开游戏目录。".to_string())?;
    let backing = vfs.backing_path(Path::new(&vpath)).map_err(|e| e.to_string())?;
    let entries = resourcefs::list_file_backups(&backing);
    let oldest = entries.last().map(|backup| backup.name.clone());
    Ok(entries
        .into_iter()
        .map(|backup| TextBackupDto {
            original: oldest.as_deref() == Some(backup.name.as_str()),
            name: backup.name,
            stamp: backup.stamp,
            seq: backup.seq,
            size: backup.size,
        })
        .collect())
}

/// Restore one automatic backup over the on-disk resource. The current file is
/// itself backed up first. Files with unapplied staged edits are refused so an
/// editor draft can never silently override the restored version later.
#[tauri::command(async)]
pub fn vfs_restore_backup(vpath: String, backup_name: String, state: State<AppState>) -> Result<(), String> {
    super::runtime::ensure_game_stopped()?;
    let mut guard = state.vfs.lock().map_err(|_| "应用 VFS 状态异常，请重启工具。".to_string())?;
    let vfs = guard.as_mut().ok_or_else(|| "尚未打开游戏目录。".to_string())?;
    let path = Path::new(&vpath);
    if vfs.dirty_paths().iter().any(|dirty| dirty.as_path() == path) {
        return Err("该文件有尚未应用的修改，请先应用或放弃修改，再恢复备份。".into());
    }
    let backing = vfs.backing_path(path).map_err(|e| e.to_string())?;
    resourcefs::restore_file_backup(&backing, &backup_name).map_err(|e| format!("{e:#}"))?;
    vfs.forget_baseline(path);
    Ok(())
}

/// Delete old backups, always keeping the original and the newest `keep - 1`.
#[tauri::command(async)]
pub fn vfs_prune_backups(vpath: String, keep: usize, state: State<AppState>) -> Result<usize, String> {
    let guard = state.vfs.lock().map_err(|_| "应用 VFS 状态异常，请重启工具。".to_string())?;
    let vfs = guard.as_ref().ok_or_else(|| "尚未打开游戏目录。".to_string())?;
    let backing = vfs.backing_path(Path::new(&vpath)).map_err(|e| e.to_string())?;
    resourcefs::prune_file_backups(&backing, keep).map_err(|e| format!("{e:#}"))
}
