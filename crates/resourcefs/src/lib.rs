//! `crates/resourcefs` - Virtual filesystem over a DVPL-packed game directory.
//!
//! Files are exposed without the `.dvpl` suffix. All reads decompress on the fly;
//! all writes are buffered in memory with a dirty flag until [`DiskVfs::flush`] is called.
//!
//! # Example
//!
//! ```no_run
//! use resourcefs::{DiskVfs, Vfs};
//! use std::path::Path;
//!
//! let mut vfs = DiskVfs::new(Path::new("GameData"));
//!
//! // Read a file (decompressed transparently):
//! let contents = vfs.read(Path::new("Shaders/pbr-lightning.slh")).unwrap();
//!
//! // Buffer a change (nothing written to disk yet):
//! vfs.write(Path::new("Shaders/pbr-lightning.slh"), contents).unwrap();
//!
//! // Flush dirty entries to disk (re-compresses → writes .dvpl):
//! vfs.flush().unwrap();
//! ```

use anyhow::{anyhow, Context, Result};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    fs::OpenOptions,
    io::Write,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use walkdir::WalkDir;

// Public types

/// Metadata about a single entry in the virtual filesystem.
#[derive(Debug, Clone)]
pub struct VfsEntry {
    /// Virtual path (no `.dvpl` suffix).
    pub path: PathBuf,
    /// `true` if the backing file on disk is DVPL-compressed.
    pub is_dvpl: bool,
    /// Size of the on-disk file (compressed if DVPL, raw otherwise).
    pub size: u64,
}

// Trait 

/// Core virtual filesystem operations.
pub trait Vfs {
    /// Read a file by its virtual path (decompresses DVPL automatically).
    ///
    /// If the file has pending in-memory changes, those are returned instead of
    /// reading from disk.
    fn read(&self, path: &Path) -> Result<Vec<u8>>;

    /// Stage bytes for a virtual path (does **not** touch disk).
    fn write(&mut self, path: &Path, data: Vec<u8>) -> Result<()>;

    /// Flush all dirty (staged) entries to disk.
    ///
    /// Files that map to a `.dvpl` on disk are re-compressed before writing.
    /// Newly created virtual paths are written as plain files (no `.dvpl`).
    fn flush(&mut self) -> Result<()>;

    /// Discard all staged (dirty) changes without touching disk.
    fn discard(&mut self);
}

// DiskVfs

/// [`Vfs`] implementation backed by a real directory on disk.
pub struct DiskVfs {
    root: PathBuf,
    /// Staged writes: virtual path → pending bytes.
    dirty: HashMap<PathBuf, Vec<u8>>,
    /// On-disk state each staged path was based on, captured when it was first
    /// read (or first staged). `flush` refuses to overwrite an externally
    /// changed file. `RefCell` lets `read(&self)` refresh this snapshot.
    baseline: RefCell<HashMap<PathBuf, DiskFingerprint>>,
}

/// Cheap content fingerprint used only to notice unexpected on-disk changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskFingerprint {
    Missing,
    Present { len: u64, hash: u64 },
}

impl DiskVfs {
    /// Create a new VFS rooted at `root`.  The directory must exist.
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            dirty: HashMap::new(),
            baseline: RefCell::new(HashMap::new()),
        }
    }

    /// List all entries (real + staged) in the virtual filesystem.
    pub fn list(&self) -> Vec<VfsEntry> {
        let mut entries: HashMap<PathBuf, VfsEntry> = HashMap::new();

        // Walk the real directory.
        for entry in WalkDir::new(&self.root)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let real_path = entry.path();
            let rel = real_path.strip_prefix(&self.root).unwrap();
            if is_internal_artifact(rel) {
                continue;
            }
            let is_dvpl = has_dvpl_ext(real_path);
            let vpath = if is_dvpl {
                strip_dvpl_ext(rel)
            } else {
                rel.to_path_buf()
            };
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            entries.insert(vpath.clone(), VfsEntry { path: vpath, is_dvpl, size });
        }

        // Overlay staged (dirty) paths.
        for (vpath, data) in &self.dirty {
            entries.entry(vpath.clone()).or_insert_with(|| VfsEntry {
                path: vpath.clone(),
                is_dvpl: false,
                size: data.len() as u64,
            });
        }

        let mut list: Vec<VfsEntry> = entries.into_values().collect();
        list.sort_by(|a, b| a.path.cmp(&b.path));
        list
    }

    /// Return `true` if `vpath` exists (either on disk or staged).
    pub fn exists(&self, vpath: &Path) -> bool {
        if self.dirty.contains_key(vpath) {
            return true;
        }
        self.real_path(vpath).is_some()
    }

    /// Return `true` if there are any unsaved (dirty) changes.
    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Return the virtual paths with staged, unapplied contents.
    pub fn dirty_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<_> = self.dirty.keys().cloned().collect();
        paths.sort();
        paths
    }

    /// Discard the staged contents for one virtual path.
    pub fn discard_path(&mut self, path: &Path) -> bool {
        self.dirty.remove(path).is_some()
    }

    /// Resolve the real on-disk path for a virtual path (checks both plain and `.dvpl`).
    fn real_path(&self, vpath: &Path) -> Option<PathBuf> {
        if validate_vpath(vpath).is_err() {
            return None;
        }
        let plain = self.root.join(vpath);
        if plain.exists() {
            return Some(plain);
        }
        let dvpl = with_dvpl_ext(&self.root.join(vpath));
        if dvpl.exists() {
            return Some(dvpl);
        }
        None
    }

    /// Determine whether the real backing file is DVPL-compressed.
    fn backing_is_dvpl(&self, vpath: &Path) -> bool {
        let dvpl = with_dvpl_ext(&self.root.join(vpath));
        dvpl.exists()
    }

    /// The real on-disk file `flush` would replace for `vpath` (whether or not
    /// it currently exists). Used by the text-backup commands.
    pub fn backing_path(&self, vpath: &Path) -> Result<PathBuf> {
        validate_vpath(vpath)?;
        if self.backing_is_dvpl(vpath) {
            Ok(with_dvpl_ext(&self.root.join(vpath)))
        } else {
            Ok(self.root.join(vpath))
        }
    }

    /// Forget the read snapshot for a path after the backing file was replaced
    /// outside the normal flush pipeline (for example when restoring a backup).
    pub fn forget_baseline(&mut self, path: &Path) {
        self.baseline.borrow_mut().remove(path);
    }

    fn fingerprint_backing(&self, vpath: &Path) -> Result<DiskFingerprint> {
        let backing = self.backing_path(vpath)?;
        match fs::metadata(&backing) {
            Ok(meta) if meta.is_file() => match fs::read(&backing) {
                Ok(bytes) => Ok(DiskFingerprint::Present {
                    len: bytes.len() as u64,
                    hash: content_hash(&bytes),
                }),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DiskFingerprint::Missing),
                Err(error) => Err(error).with_context(|| format!("read {}", backing.display())),
            },
            Ok(_) => Ok(DiskFingerprint::Missing),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DiskFingerprint::Missing),
            Err(error) => Err(error).with_context(|| format!("inspect {}", backing.display())),
        }
    }
}

impl Vfs for DiskVfs {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        validate_vpath(path)?;
        // Dirty cache takes priority.
        if let Some(data) = self.dirty.get(path) {
            return Ok(data.clone());
        }

        let real = self
            .real_path(path)
            .ok_or_else(|| anyhow!("file not found in VFS: {}", path.display()))?;

        let bytes = fs::read(&real)
            .with_context(|| format!("read {}", real.display()))?;

        let result = if has_dvpl_ext(&real) {
            dvpl::unpack(&bytes)
                .with_context(|| format!("unpack {}", real.display()))
        } else {
            Ok(bytes)
        };
        if result.is_ok() {
            let fingerprint = self.fingerprint_backing(path)?;
            self.baseline.borrow_mut().insert(path.to_path_buf(), fingerprint);
        }
        result
    }

    fn write(&mut self, path: &Path, data: Vec<u8>) -> Result<()> {
        validate_vpath(path)?;
        if !self.baseline.borrow().contains_key(path) {
            let fingerprint = self.fingerprint_backing(path)?;
            self.baseline.borrow_mut().insert(path.to_path_buf(), fingerprint);
        }
        self.dirty.insert(path.to_path_buf(), data);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(self.dirty.len());
        // Refuse the whole batch if any file changed on disk since it was read.
        let mut conflicts: Vec<String> = Vec::new();
        for vpath in self.dirty.keys() {
            let expected = self.baseline.borrow().get(vpath).copied().unwrap_or(DiskFingerprint::Missing);
            let current = self.fingerprint_backing(vpath)?;
            if expected != current {
                conflicts.push(vpath.to_string_lossy().into_owned());
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            return Err(anyhow!(
                "检测到外部修改，已取消应用：{}。请重新打开这些文件确认磁盘内容后再修改。",
                conflicts.join("、")
            ));
        }
        let mut baselines: Vec<(PathBuf, DiskFingerprint)> = Vec::with_capacity(self.dirty.len());
        for (vpath, data) in &self.dirty {
            validate_vpath(vpath).with_context(|| format!("invalid virtual path {}", vpath.display()))?;
            let real_path = if self.backing_is_dvpl(vpath) {
                // Re-use the existing .dvpl backing file.
                with_dvpl_ext(&self.root.join(vpath))
            } else {
                // Write as a plain file (could be a new virtual file).
                self.root.join(vpath)
            };

            let on_disk = if has_dvpl_ext(&real_path) {
                dvpl::pack(data)
                    .with_context(|| format!("pack {}", vpath.display()))?
            } else {
                data.clone()
            };
            baselines.push((vpath.clone(), DiskFingerprint::Present { len: on_disk.len() as u64, hash: content_hash(&on_disk) }));
            files.push((real_path, on_disk));
        }
        // Prepare every temp file and backup before the first rename. If a
        // commit fails, already committed targets are restored from backups.
        write_files_atomic(&files)?;
        self.dirty.clear();
        {
            let mut baseline = self.baseline.borrow_mut();
            for (vpath, fingerprint) in baselines {
                baseline.insert(vpath, fingerprint);
            }
        }
        Ok(())
    }

    fn discard(&mut self) {
        self.dirty.clear();
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Virtual paths must be a non-empty chain of normal components. Absolute
/// paths, drive prefixes, `.` and `..` are rejected before touching the disk.
fn validate_vpath(path: &Path) -> Result<()> {
    let mut components = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => components += 1,
            _ => return Err(anyhow!("invalid virtual path: {}", path.display())),
        }
    }
    if components == 0 {
        return Err(anyhow!("virtual path is empty"));
    }
    Ok(())
}

/// Backup files and temporary artifacts live next to game files; they must not
/// show up as editable resources in the VFS.
fn is_internal_artifact(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return false; };
    name.contains(".bak_") || name.ends_with(".tmp")
}

fn write_temp_verified(path: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = PathBuf::from(name);
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if fs::read(&tmp)? != bytes {
            return Err(std::io::Error::other(format!("写入校验不一致: {}", path.display())));
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(tmp),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// Atomically replace `path`: unique sibling temp + sync_all + read-back, then
/// rename. The temp is unique so two writers cannot corrupt each other's tmp.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = write_temp_verified(path, bytes)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// A backup carries a millisecond timestamp plus a sequence suffix on clashes.
/// The destination is created exclusively so concurrent backups never clobber
/// one another.
pub fn backup_file(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    for sequence in 0u32..100_000 {
        let mut candidate = path.as_os_str().to_os_string();
        candidate.push(format!(".bak_{stamp}"));
        if sequence > 0 {
            candidate.push(format!("_{sequence}"));
        }
        let candidate = PathBuf::from(candidate);
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => {
                drop(file);
                if let Err(error) = fs::copy(path, &candidate) {
                    let _ = fs::remove_file(&candidate);
                    return Err(error);
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::other(format!("too many backups for {}", path.display())))
}

/// Write a set of files as one recoverable operation.
///
/// Every temp file and every backup is created before the first target is
/// replaced. If a rename fails, already committed targets are restored from
/// their backups (or removed when they did not exist before). The returned
/// vector contains the backups that were created.
pub fn write_files_atomic(files: &[(PathBuf, Vec<u8>)]) -> Result<Vec<PathBuf>> {
    let mut seen = std::collections::HashSet::new();
    for (path, _) in files {
        if !seen.insert(path.clone()) {
            return Err(anyhow!("duplicate write target: {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create parent dirs for {}", path.display()))?;
        }
    }

    let cleanup = |temps: &[PathBuf]| {
        for temp in temps {
            let _ = fs::remove_file(temp);
        }
    };

    let mut temps: Vec<PathBuf> = Vec::with_capacity(files.len());
    for (path, bytes) in files {
        match write_temp_verified(path, bytes) {
            Ok(temp) => temps.push(temp),
            Err(error) => {
                cleanup(&temps);
                return Err(error).with_context(|| format!("prepare write {}", path.display()));
            }
        }
    }

    let mut backups: Vec<Option<PathBuf>> = Vec::with_capacity(files.len());
    for (path, _) in files {
        if path.is_file() {
            match backup_file(path) {
                Ok(backup) => backups.push(Some(backup)),
                Err(error) => {
                    cleanup(&temps);
                    return Err(error).with_context(|| format!("backup {}", path.display()));
                }
            }
        } else {
            backups.push(None);
        }
    }

    let mut committed: Vec<usize> = Vec::new();
    let mut failure: Option<anyhow::Error> = None;
    for (index, (path, _)) in files.iter().enumerate() {
        match fs::rename(&temps[index], path) {
            Ok(()) => committed.push(index),
            Err(error) => {
                failure = Some(anyhow!("replace {}: {error}", path.display()));
                break;
            }
        }
    }

    if let Some(error) = failure {
        let mut rollback_errors = Vec::new();
        for &index in committed.iter().rev() {
            let target = &files[index].0;
            let result = match &backups[index] {
                Some(backup) => copy_atomic(backup, target),
                None => match fs::remove_file(target) {
                    Ok(()) => Ok(()),
                    Err(remove_error) if remove_error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(remove_error) => Err(remove_error),
                },
            };
            if let Err(rollback_error) = result {
                rollback_errors.push(format!("{}: {rollback_error}", target.display()));
            }
        }
        cleanup(&temps);
        if !rollback_errors.is_empty() {
            return Err(anyhow!(
                "{error}; rollback failed for: {}",
                rollback_errors.join("; ")
            ));
        }
        return Err(error.context("batch write failed; committed files were rolled back"));
    }

    Ok(backups.into_iter().flatten().collect())
}

/// 原子复制（经由 write_atomic）。
pub fn copy_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    let data = fs::read(src)?;
    write_atomic(dst, &data)
}

/// FNV-1a. This is a change detector, not a password or signature hash.
fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// A `.bak_<timestamp>[_sequence]` sibling of a game resource.
#[derive(Debug, Clone)]
pub struct FileBackup {
    pub path: PathBuf,
    pub name: String,
    pub stamp: u64,
    pub seq: u32,
    pub size: u64,
}

/// Backups of one file ordered oldest first (the first entry is the original).
fn backups_oldest_first(path: &Path) -> Vec<FileBackup> {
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
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&prefix) else { continue; };
        let mut parts = rest.split('_');
        let Some(stamp) = parts.next().and_then(|value| value.parse::<u64>().ok()) else { continue; };
        let seq = match parts.next() {
            None => 0,
            Some(value) => match value.parse::<u32>() {
                Ok(seq) => seq,
                Err(_) => continue,
            },
        };
        if parts.next().is_some() {
            continue;
        }
        let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        entries.push(FileBackup { path: entry.path(), name, stamp, seq, size });
    }
    entries.sort_by_key(|backup| (backup.stamp, backup.seq));
    entries
}

/// All backups belonging to `path`, newest first. Older releases wrote second
/// timestamps without a sequence; numeric sorting still orders them correctly.
pub fn list_file_backups(path: &Path) -> Vec<FileBackup> {
    let mut entries = backups_oldest_first(path);
    entries.reverse();
    entries
}

/// Put one backup of `path` back in place. Only backups created for this exact
/// file name are accepted. The version being replaced is first saved as a new
/// backup, so a restore can itself be undone.
pub fn restore_file_backup(path: &Path, backup_name: &str) -> Result<()> {
    if backup_name.is_empty() || backup_name.contains(['/', '\\']) || backup_name == "." || backup_name == ".." {
        return Err(anyhow!("无效的备份文件名"));
    }
    let backup = backups_oldest_first(path)
        .into_iter()
        .find(|entry| entry.name == backup_name)
        .ok_or_else(|| anyhow!("指定的备份不属于该文件：{backup_name}"))?;
    let bytes = fs::read(&backup.path).with_context(|| format!("read backup {}", backup.path.display()))?;
    if path.is_file() {
        backup_file(path).with_context(|| format!("backup current {}", path.display()))?;
    }
    write_atomic(path, &bytes).with_context(|| format!("restore {}", path.display()))
}

/// Remove old backups while always keeping the oldest (original) backup and the
/// newest `keep - 1` entries. Returns the number of deleted files.
pub fn prune_file_backups(path: &Path, keep: usize) -> Result<usize> {
    if keep == 0 {
        return Err(anyhow!("至少保留 1 份备份（最早的原版）"));
    }
    let entries = backups_oldest_first(path);
    if entries.len() <= keep {
        return Ok(0);
    }
    let mut retained = std::collections::HashSet::new();
    retained.insert(entries[0].name.clone());
    if keep > 1 {
        for backup in entries.iter().skip(entries.len() - (keep - 1)) {
            retained.insert(backup.name.clone());
        }
    }
    let mut removed = 0usize;
    for backup in entries {
        if retained.contains(&backup.name) {
            continue;
        }
        fs::remove_file(&backup.path).with_context(|| format!("remove backup {}", backup.path.display()))?;
        removed += 1;
    }
    Ok(removed)
}

fn has_dvpl_ext(path: &Path) -> bool {
    path.extension().map(|e| e == "dvpl").unwrap_or(false)
}

/// Strip the final `.dvpl` suffix from a path: `foo.yaml.dvpl` → `foo.yaml`.
fn strip_dvpl_ext(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_suffix(".dvpl") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

/// Append `.dvpl` to a path: `foo.yaml` → `foo.yaml.dvpl`.
fn with_dvpl_ext(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.dvpl", path.to_string_lossy()))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn make_dvpl(data: &[u8]) -> Vec<u8> {
        dvpl::pack(data).unwrap()
    }

    #[test]
    fn read_dvpl_transparently() {
        let dir = TempDir::new().unwrap();
        let dvpl_path = dir.path().join("hello.txt.dvpl");
        fs::write(&dvpl_path, make_dvpl(b"hello world")).unwrap();

        let vfs = DiskVfs::new(dir.path());
        let out = vfs.read(Path::new("hello.txt")).unwrap();
        assert_eq!(out, b"hello world");
    }

    #[test]
    fn write_is_buffered_not_flushed() {
        let dir = TempDir::new().unwrap();
        let dvpl_path = dir.path().join("file.txt.dvpl");
        fs::write(&dvpl_path, make_dvpl(b"original")).unwrap();

        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("file.txt"), b"modified".to_vec()).unwrap();

        // Disk should still have the original.
        let on_disk = dvpl::unpack(&fs::read(&dvpl_path).unwrap()).unwrap();
        assert_eq!(on_disk, b"original");

        // But in-memory read should return the pending value.
        let mem = vfs.read(Path::new("file.txt")).unwrap();
        assert_eq!(mem, b"modified");
    }

    #[test]
    fn flush_writes_to_disk() {
        let dir = TempDir::new().unwrap();
        let dvpl_path = dir.path().join("file.txt.dvpl");
        fs::write(&dvpl_path, make_dvpl(b"original")).unwrap();

        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("file.txt"), b"flushed".to_vec()).unwrap();
        vfs.flush().unwrap();

        assert!(!vfs.is_dirty());
        let on_disk = dvpl::unpack(&fs::read(&dvpl_path).unwrap()).unwrap();
        assert_eq!(on_disk, b"flushed");
    }

    #[test]
    fn flush_keeps_recoverable_backup() {
        let dir = TempDir::new().unwrap();
        let dvpl_path = dir.path().join("file.txt.dvpl");
        let original = make_dvpl(b"original");
        fs::write(&dvpl_path, &original).unwrap();

        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("file.txt"), b"flushed".to_vec()).unwrap();
        vfs.flush().unwrap();

        let backups: Vec<PathBuf> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("file.txt.dvpl.bak_")).unwrap_or(false))
            .collect();
        assert_eq!(backups.len(), 1, "one backup per overwritten file");
        assert_eq!(fs::read(&backups[0]).unwrap(), original, "backup is a byte copy of the previous .dvpl");
    }

    #[test]
    fn discard_clears_dirty() {
        let dir = TempDir::new().unwrap();
        let dvpl_path = dir.path().join("file.txt.dvpl");
        fs::write(&dvpl_path, make_dvpl(b"original")).unwrap();

        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("file.txt"), b"changed".to_vec()).unwrap();
        assert!(vfs.is_dirty());
        vfs.discard();
        assert!(!vfs.is_dirty());

        let out = vfs.read(Path::new("file.txt")).unwrap();
        assert_eq!(out, b"original");
    }

    #[test]
    fn reports_and_discards_individual_dirty_paths() {
        let dir = TempDir::new().unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("b.txt"), b"b".to_vec()).unwrap();
        vfs.write(Path::new("a.txt"), b"a".to_vec()).unwrap();

        assert_eq!(vfs.dirty_paths(), [PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
        assert!(vfs.discard_path(Path::new("a.txt")));
        assert_eq!(vfs.dirty_paths(), [PathBuf::from("b.txt")]);
        assert!(!vfs.discard_path(Path::new("missing.txt")));
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("outside.txt"), b"secret").unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        assert!(vfs.read(Path::new("../outside.txt")).is_err());
        assert!(vfs.write(Path::new("../outside.txt"), b"changed".to_vec()).is_err());
        assert!(vfs.write(dir.path().join("outside.txt").as_path(), b"changed".to_vec()).is_err());
        assert!(vfs.read(Path::new("nested/../../outside.txt")).is_err());
    }

    #[test]
    fn list_hides_backups_and_temporary_artifacts() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt.dvpl"), make_dvpl(b"a")).unwrap();
        fs::write(dir.path().join("a.txt.dvpl.bak_1700000000000"), b"backup").unwrap();
        fs::write(dir.path().join("b.txt.123.1.tmp"), b"temp").unwrap();
        let paths: Vec<PathBuf> = DiskVfs::new(dir.path()).list().into_iter().map(|entry| entry.path).collect();
        assert_eq!(paths, [PathBuf::from("a.txt")]);
    }

    #[test]
    fn flush_rolls_back_committed_files_when_a_later_target_fails() {
        let dir = TempDir::new().unwrap();
        let a = dir.path().join("a.txt.dvpl");
        let original = make_dvpl(b"original-a");
        fs::write(&a, &original).unwrap();
        // A directory at the second target makes the final rename fail.
        fs::create_dir(dir.path().join("b.txt")).unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("a.txt"), b"new-a".to_vec()).unwrap();
        vfs.write(Path::new("b.txt"), b"new-b".to_vec()).unwrap();
        let error = vfs.flush().unwrap_err().to_string();
        assert!(error.contains("batch write failed") || error.contains("replace"), "unexpected error: {error}");
        assert!(vfs.is_dirty(), "failed flush must keep pending edits");
        assert_eq!(fs::read(&a).unwrap(), original, "already committed target must be restored");
        assert!(dir.path().join("b.txt").is_dir());
    }

    #[test]
    fn text_backups_are_listed_restored_and_pruned() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("file.txt");
        fs::write(&path, b"v0").unwrap();
        let b1 = backup_file(&path).unwrap();
        fs::write(&path, b"v1").unwrap();
        let b2 = backup_file(&path).unwrap();
        fs::write(&path, b"v2").unwrap();
        let b3 = backup_file(&path).unwrap();
        let n1 = b1.file_name().unwrap().to_string_lossy().into_owned();
        let n2 = b2.file_name().unwrap().to_string_lossy().into_owned();
        let n3 = b3.file_name().unwrap().to_string_lossy().into_owned();
        fs::write(dir.path().join("file.txt.bak_123_not-a-sequence"), b"junk").unwrap();
        fs::write(dir.path().join("other.txt.bak_456"), b"other").unwrap();

        let listed = list_file_backups(&path);
        let names: Vec<&str> = listed.iter().map(|backup| backup.name.as_str()).collect();
        assert_eq!(names, [n3.as_str(), n2.as_str(), n1.as_str()], "newest first, malformed/sibling entries ignored");
        assert_eq!(listed[0].size, 2);

        restore_file_backup(&path, &n2).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"v1");
        let after_restore = list_file_backups(&path);
        assert_eq!(after_restore.len(), 4, "the replaced version is saved before restoring");
        let n4 = after_restore[0].name.clone();
        assert_eq!(fs::read(&after_restore[0].path).unwrap(), b"v2");

        assert!(restore_file_backup(&path, "../file.txt").is_err());
        assert!(restore_file_backup(&path, "other.txt.bak_456").is_err());
        assert!(fs::read(dir.path().join("other.txt.bak_456")).is_ok(), "foreign backup is untouched");

        assert_eq!(prune_file_backups(&path, 2).unwrap(), 2, "keeps the original and the newest");
        let remaining: Vec<String> = list_file_backups(&path).into_iter().map(|backup| backup.name).collect();
        assert_eq!(remaining, [n4, n1]);
        assert_eq!(fs::read(&path).unwrap(), b"v1", "pruning never touches the live file");
        assert_eq!(prune_file_backups(&path, 2).unwrap(), 0);
        assert!(prune_file_backups(&path, 0).is_err());
    }

    #[test]
    fn flush_refuses_to_overwrite_external_changes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, b"original").unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        assert_eq!(vfs.read(Path::new("a.txt")).unwrap(), b"original");
        vfs.write(Path::new("a.txt"), b"staged".to_vec()).unwrap();
        fs::write(&path, b"external").unwrap();

        let error = vfs.flush().unwrap_err().to_string();
        assert!(error.contains("外部修改") && error.contains("a.txt"), "unexpected error: {error}");
        assert!(vfs.is_dirty());
        assert_eq!(fs::read(&path).unwrap(), b"external", "external content must survive");
        assert_eq!(vfs.read(Path::new("a.txt")).unwrap(), b"staged", "pending edits are kept");
    }

    #[test]
    fn flush_refuses_to_create_over_a_new_external_file() {
        let dir = TempDir::new().unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        vfs.write(Path::new("new.txt"), b"staged".to_vec()).unwrap();
        fs::write(dir.path().join("new.txt"), b"external").unwrap();

        let error = vfs.flush().unwrap_err().to_string();
        assert!(error.contains("new.txt"), "unexpected error: {error}");
        assert_eq!(fs::read(dir.path().join("new.txt")).unwrap(), b"external");
        assert!(vfs.is_dirty());
    }

    #[test]
    fn flush_refreshes_baseline_for_successive_applies() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, b"v0").unwrap();
        let mut vfs = DiskVfs::new(dir.path());
        assert_eq!(vfs.read(Path::new("a.txt")).unwrap(), b"v0");
        vfs.write(Path::new("a.txt"), b"v1".to_vec()).unwrap();
        vfs.flush().unwrap();
        vfs.write(Path::new("a.txt"), b"v2".to_vec()).unwrap();
        vfs.flush().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"v2");
        assert!(!vfs.is_dirty());
        assert_eq!(vfs.read(Path::new("a.txt")).unwrap(), b"v2");
    }
}
