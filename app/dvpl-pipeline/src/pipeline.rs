use anyhow::{anyhow, Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

pub struct DecryptOptions {
    pub delete_dvpl_after_decrypt: bool,
}

pub struct EncryptBackOptions {
    pub delete_plain_after_encrypt_back: bool,
    pub overwrite: bool,
}

fn absolute_normalized(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).with_context(|| format!("resolve {}", path.display()))?;
    if absolute.exists() {
        Ok(fs::canonicalize(&absolute).with_context(|| format!("canonicalize {}", absolute.display()))?)
    } else {
        Ok(absolute)
    }
}

fn ensure_disjoint(src: &Path, dst: &Path) -> Result<()> {
    let src = absolute_normalized(src)?;
    let dst = absolute_normalized(dst)?;
    if dst == src || dst.starts_with(&src) || src.starts_with(&dst) {
        return Err(anyhow!(
            "source and destination overlap ({} vs {}); choose a destination outside the source tree",
            src.display(),
            dst.display()
        ));
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| anyhow!("invalid output path {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(name);
    let mut file = fs::File::create(&tmp).with_context(|| format!("create {}", tmp.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if fs::read(&tmp).ok().as_deref() != Some(bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!("read-back verification failed for {}", path.display()));
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("replace {}", path.display()));
    }
    Ok(())
}

pub fn copy_tree_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(anyhow!("input must be a directory"));
    }
    ensure_disjoint(src, dst)?;
    let entries: Vec<PathBuf> = WalkDir::new(src)
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("walk {}", src.display()))?
        .into_iter()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    fs::create_dir_all(dst).with_context(|| format!("create dst dir: {}", dst.display()))?;

    for p in &entries {
        let rel = p.strip_prefix(src).unwrap();
        let out_path = dst.join(rel);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(p, &out_path)
            .with_context(|| format!("copy {} -> {}", p.display(), out_path.display()))?;
    }
    Ok(())
}

pub fn decrypt_tree_recursive(
    src_original: &Path,
    dst_decrypted: &Path,
    opts: DecryptOptions,
) -> Result<Vec<PathBuf>> {
    ensure_disjoint(src_original, dst_decrypted)?;
    let entries: Vec<PathBuf> = WalkDir::new(src_original)
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("walk {}", src_original.display()))?
        .into_iter()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .collect();
    fs::create_dir_all(dst_decrypted)?;
    let mut written = Vec::new();

    for p in &entries {
        if !crate::utils::is_dvpl(p) {
            continue;
        }

        let rel = p.strip_prefix(src_original).unwrap();
        let out_path = dst_decrypted.join(rel);
        let decrypted_path = crate::utils::dvpl_original_name(&out_path);

        if let Some(parent) = decrypted_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let bytes = fs::read(p).with_context(|| format!("read {}", p.display()))?;
        let decrypted = dvpl::unpack(&bytes)
            .with_context(|| format!("unpack dvpl {}", p.display()))?;
        write_atomic(&decrypted_path, &decrypted)?;
        written.push(decrypted_path);

        if opts.delete_dvpl_after_decrypt {
            fs::remove_file(p).with_context(|| format!("delete decrypted source {}", p.display()))?;
        }
    }
    Ok(written)
}

pub fn encrypt_back_tree_recursive(
    src_decrypted: &Path,
    decrypted_files: &[PathBuf],
    opts: EncryptBackOptions,
) -> Result<()> {
    for p in decrypted_files {
        if crate::utils::is_dvpl(p) || !p.starts_with(src_decrypted) {
            continue;
        }

        let bytes = fs::read(p).with_context(|| format!("read {}", p.display()))?;
        let packed = dvpl::pack(&bytes)
            .with_context(|| format!("pack {}", p.display()))?;
        let out_path = PathBuf::from(format!("{}.dvpl", p.to_string_lossy()));
        if out_path.exists() && !opts.overwrite {
            return Err(anyhow!(
                "refusing to overwrite existing {}; pass --overwrite to replace it",
                out_path.display()
            ));
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&out_path, &packed)?;

        if opts.delete_plain_after_encrypt_back {
            fs::remove_file(p).with_context(|| format!("delete plaintext {}", p.display()))?;
        }
    }
    Ok(())
}
