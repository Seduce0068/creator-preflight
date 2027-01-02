//! Copy-on-Write public export with embargo gate, atomic no-clobber write, and metadata stripping.

use crate::checks::json_escape;
use crate::embargo::verify_embargo;
use crate::image_inspect::{
    inspect_bytes, is_jpeg_metadata_marker, is_png_metadata_chunk, scan_jpeg_entropy_to_marker,
    ImageFormat, ImageInfo,
};
use crate::okf::{ProjectManifest, RightsRecord};
use crate::safety::{atomic_write_new, is_symlink, same_file_identity, sanitize_human_text};
use crate::sha256::sha256_bytes_hex;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub struct StripBytesResult {
    /// Pre-strip image metadata (reflects original input size and findings).
    pub info: ImageInfo,
    pub bytes: Vec<u8>,
    pub removed_chunks: usize,
}

pub struct ExportResult {
    pub output_path: PathBuf,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub removed_chunks: usize,
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub bytes_saved: usize,
    pub input_sha256: String,
    pub output_sha256: String,
}

/// Inspect and strip embedded metadata chunks/segments from PNG or JPEG bytes in memory.
///
/// Rejects raw PSD bytes because public exports must be flattened to PNG or JPEG first.
pub fn strip_metadata_bytes(data: &[u8]) -> Result<StripBytesResult, String> {
    let info = inspect_bytes(data)?;
    let (bytes, removed_chunks) = match info.format {
        ImageFormat::Png => strip_png_metadata(data)?,
        ImageFormat::Jpeg => strip_jpeg_metadata(data)?,
        ImageFormat::Psd => {
            return Err(
                "refusing to export raw PSD to public directory (convert to PNG/JPEG first)"
                    .to_string(),
            );
        }
    };
    Ok(StripBytesResult {
        info,
        bytes,
        removed_chunks,
    })
}

pub fn export_public(
    project: &ProjectManifest,
    rights: Option<&RightsRecord>,
    input: &Path,
    out_dir: &Path,
    now_override: Option<&str>,
) -> Result<ExportResult, (i32, String)> {
    let verdict = verify_embargo(project, rights, now_override).map_err(|e| (2, e))?;
    if !verdict.allowed {
        return Err((1, format!("embargo gate denied export: {}", verdict.reason)));
    }

    let file_name = input
        .file_name()
        .ok_or_else(|| (2, format!("invalid input path '{}'", input.display())))?;

    let canon_in = fs::canonicalize(input).map_err(|e| {
        (
            2,
            format!("failed to access input '{}': {e}", input.display()),
        )
    })?;
    let input_parent = canon_in
        .parent()
        .ok_or_else(|| (2, "cannot resolve input parent directory".to_string()))?;

    // Validate out_dir (including nonexistent descendants and symlinked ancestor prefixes)
    // BEFORE creating any directory so rejected CoW calls never mutate the filesystem.
    validate_out_dir_before_create(out_dir, input_parent)?;

    let raw = fs::read(input).map_err(|e| {
        (
            2,
            format!("failed to read input '{}': {e}", input.display()),
        )
    })?;
    let stripped = strip_metadata_bytes(&raw).map_err(|e| (1, e))?;
    let info = stripped.info;
    let cleaned = stripped.bytes;
    let removed_chunks = stripped.removed_chunks;

    fs::create_dir_all(out_dir).map_err(|e| {
        (
            2,
            format!("failed to create out_dir '{}': {e}", out_dir.display()),
        )
    })?;

    let canon_out_dir = fs::canonicalize(out_dir).map_err(|e| {
        (
            2,
            format!("failed to resolve out_dir '{}': {e}", out_dir.display()),
        )
    })?;
    if canon_out_dir == input_parent || canon_out_dir.starts_with(input_parent) {
        return Err((
            2,
            "Copy-on-Write violation: --out-dir must not equal or reside inside input directory"
                .to_string(),
        ));
    }

    let output_path = out_dir.join(file_name);
    if is_symlink(&output_path) || same_file_identity(&output_path, input) {
        return Err((
            2,
            format!(
                "Copy-on-Write violation: destination '{}' is a symlink or aliases input",
                output_path.display()
            ),
        ));
    }

    atomic_write_new(&output_path, &cleaned).map_err(|e| (2, e))?;

    let input_bytes = raw.len();
    let output_bytes = cleaned.len();
    Ok(ExportResult {
        output_path,
        format: info.format,
        width: info.width_px,
        height: info.height_px,
        removed_chunks,
        input_bytes,
        output_bytes,
        bytes_saved: input_bytes.saturating_sub(output_bytes),
        input_sha256: sha256_bytes_hex(&raw),
        output_sha256: sha256_bytes_hex(&cleaned),
    })
}

/// Resolves `out_dir` (even when it or intermediate parents do not yet exist) without mutating
/// the filesystem, rejecting symlinked prefixes and any target equal to or inside `input_parent`.
fn validate_out_dir_before_create(
    out_dir: &Path,
    input_parent: &Path,
) -> Result<(), (i32, String)> {
    let abs_out = if out_dir.is_absolute() {
        out_dir.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| (2, format!("failed to determine current directory: {e}")))?
            .join(out_dir)
    };

    // Walk prefixes from root downward; reject any existing symlink along the path.
    let mut prefix = PathBuf::new();
    for comp in abs_out.components() {
        prefix.push(comp);
        if is_symlink(&prefix) {
            return Err((
                2,
                format!(
                    "Copy-on-Write violation: path component '{}' of --out-dir is a symlink",
                    prefix.display()
                ),
            ));
        }
    }

    // Find nearest existing ancestor and normalize remaining tail lexically on top of its canonical path.
    let mut existing = abs_out.as_path();
    let mut tail_rev: Vec<Component<'_>> = Vec::new();
    while !existing.exists() {
        if let Some(name) = existing.file_name() {
            tail_rev.push(Component::Normal(name));
            match existing.parent() {
                Some(p) => existing = p,
                None => break,
            }
        } else {
            break;
        }
    }

    let mut resolved = fs::canonicalize(existing).map_err(|e| {
        (
            2,
            format!(
                "failed to resolve ancestor '{}' of --out-dir: {e}",
                existing.display()
            ),
        )
    })?;
    for comp in tail_rev.into_iter().rev() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(seg) => resolved.push(seg),
            _ => {}
        }
    }

    if resolved == input_parent || resolved.starts_with(input_parent) {
        return Err((
            2,
            "Copy-on-Write violation: --out-dir must not equal or reside inside input directory"
                .to_string(),
        ));
    }
    Ok(())
}

fn strip_png_metadata(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("invalid PNG signature".to_string());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..8]);
    let mut pos = 8usize;
    let mut removed = 0usize;

    while pos + 12 <= data.len() {
        let len =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let chunk_type = &data[pos + 4..pos + 8];
        let total = 12usize
            .checked_add(len)
            .ok_or_else(|| "PNG chunk overflow".to_string())?;
        let chunk_end = pos
            .checked_add(total)
            .ok_or_else(|| "PNG chunk overflow".to_string())?;
        if chunk_end > data.len() {
            return Err("truncated PNG chunk during strip".to_string());
        }

        if is_png_metadata_chunk(chunk_type) {
            removed += 1;
        } else {
            out.extend_from_slice(&data[pos..chunk_end]);
        }

        pos = chunk_end;
        if chunk_type == b"IEND" {
            if pos < data.len() {
                removed += 1;
            }
            break;
        }
    }
    Ok((out, removed))
}

fn strip_jpeg_metadata(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if data.len() < 2 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err("invalid JPEG signature".to_string());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut pos = 2usize;
    let mut removed = 0usize;
    let mut seen_eoi = false;

    while pos < data.len() {
        if data[pos] != 0xFF {
            return Err("corrupted JPEG marker during strip".to_string());
        }
        let marker_start = pos;
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            return Err("truncated JPEG marker during strip".to_string());
        }
        let marker = data[pos];
        pos += 1;

        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            seen_eoi = true;
            if pos < data.len() {
                removed += 1;
            }
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&data[marker_start..pos]);
            continue;
        }
        if pos + 2 > data.len() {
            return Err("truncated JPEG segment during strip".to_string());
        }
        let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        let seg_end = pos
            .checked_add(seg_len)
            .ok_or_else(|| "invalid JPEG segment length during strip".to_string())?;
        if seg_len < 2 || seg_end > data.len() {
            return Err("invalid JPEG segment length during strip".to_string());
        }
        let payload = &data[pos + 2..seg_end];

        if marker == 0xDA {
            let next_marker = scan_jpeg_entropy_to_marker(data, seg_end)?;
            out.extend_from_slice(&data[marker_start..next_marker]);
            pos = next_marker;
            continue;
        }

        if marker == 0xE0 {
            if payload.len() >= 14 && &payload[..5] == b"JFIF\0" {
                if payload.len() > 14 || payload[12] != 0 || payload[13] != 0 {
                    // Preserve JFIF DPI/version header while stripping embedded thumbnail bytes.
                    out.extend_from_slice(&[0xFF, 0xE0]);
                    out.extend_from_slice(&16u16.to_be_bytes());
                    out.extend_from_slice(&payload[..12]);
                    out.extend_from_slice(&[0, 0]);
                    removed += 1;
                } else {
                    out.extend_from_slice(&data[marker_start..seg_end]);
                }
            } else {
                // Non-JFIF APP0 (e.g. JFXX thumbnail extension) is stripped.
                removed += 1;
            }
        } else if is_jpeg_metadata_marker(marker) {
            removed += 1;
        } else {
            out.extend_from_slice(&data[marker_start..seg_end]);
        }
        pos = seg_end;
    }

    if !seen_eoi {
        return Err("truncated JPEG (missing EOI) during strip".to_string());
    }

    Ok((out, removed))
}

pub fn format_export_human(res: &ExportResult) -> String {
    let out_path = res.output_path.to_string_lossy();
    format!(
        "[OK] exported {} ({} bytes, stripped {} metadata chunks/segments)",
        sanitize_human_text(&out_path),
        res.output_bytes,
        res.removed_chunks
    )
}

pub fn format_export_json(res: &ExportResult) -> String {
    let out_path = res.output_path.to_string_lossy();
    format!(
        "{{\n  \"status\": \"ok\",\n  \"output_path\": \"{}\",\n  \"format\": \"{}\",\n  \"width\": {},\n  \"height\": {},\n  \"input_bytes\": {},\n  \"output_bytes\": {},\n  \"bytes_saved\": {},\n  \"removed_chunks\": {},\n  \"input_sha256\": \"{}\",\n  \"output_sha256\": \"{}\"\n}}",
        json_escape(&out_path),
        res.format.as_str(),
        res.width,
        res.height,
        res.input_bytes,
        res.output_bytes,
        res.bytes_saved,
        res.removed_chunks,
        json_escape(&res.input_sha256),
        json_escape(&res.output_sha256)
    )
}
