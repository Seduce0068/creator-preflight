//! Shared Copy-on-Write (CoW), symlink/hardlink identity guards, and atomic file write helpers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns true if `a` and `b` refer to the same underlying file (via canonical path or inode).
pub fn same_file_identity(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        if ca == cb {
            return true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            if ma.dev() == mb.dev() && ma.ino() == mb.ino() {
                return true;
            }
        }
    }
    false
}

/// Checks whether a path is a symlink using `symlink_metadata` (does not follow links).
pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Atomically writes a brand-new file using `create_new` + temp file + `hard_link`/`rename`,
/// refusing to overwrite any existing file or symlink at `dest`.
pub fn atomic_write_new(dest: &Path, data: &[u8]) -> Result<(), String> {
    if fs::symlink_metadata(dest).is_ok() {
        return Err(format!(
            "Copy-on-Write violation: destination '{}' already exists (refusing to overwrite)",
            dest.display()
        ));
    }

    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let tmp_path = unique_temp_path(parent, ".creator-preflight-tmp");

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("failed to create temp file '{}': {e}", tmp_path.display()))?;

    if let Err(e) = file.write_all(data).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp file '{}': {e}",
            tmp_path.display()
        ));
    }
    drop(file);

    // `hard_link` fails atomically if `dest` was created concurrently, guaranteeing no clobber.
    match fs::hard_link(&tmp_path, dest) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(format!(
                "failed to atomically publish '{}': {e}",
                dest.display()
            ))
        }
    }
}

/// Atomically replaces or creates `dest` via `create_new` temp file + `rename`,
/// refusing to follow a symlink at `dest`.
pub fn atomic_write_replace(dest: &Path, data: &[u8]) -> Result<(), String> {
    if is_symlink(dest) {
        return Err(format!(
            "Copy-on-Write violation: destination '{}' is a symlink (refusing to follow)",
            dest.display()
        ));
    }

    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|e| {
        format!(
            "failed to create parent directory '{}': {e}",
            parent.display()
        )
    })?;

    let tmp_path = unique_temp_path(parent, ".creator-preflight-prov");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("failed to create temp file '{}': {e}", tmp_path.display()))?;

    if let Err(e) = file.write_all(data).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to write temp file '{}': {e}",
            tmp_path.display()
        ));
    }
    drop(file);

    if let Err(e) = fs::rename(&tmp_path, dest) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to atomically rename temp file to '{}': {e}",
            dest.display()
        ));
    }
    Ok(())
}

/// Strips ASCII control characters (including ANSI ESC) for safe human terminal output.
pub fn sanitize_human_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn unique_temp_path(parent: &Path, prefix: &str) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    parent.join(format!("{prefix}-{}-{seq}", std::process::id()))
}
