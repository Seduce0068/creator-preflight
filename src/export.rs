//! Copy-on-Write public export with embargo gate, atomic no-clobber write, and metadata stripping.

use crate::embargo::verify_embargo;
use crate::image_inspect::{
    inspect_bytes, is_jpeg_metadata_marker, is_png_metadata_chunk, scan_jpeg_entropy_to_marker,
    ImageFormat,
};
use crate::okf::{ProjectManifest, RightsRecord};
use crate::safety::{atomic_write_new, is_symlink, same_file_identity};
use std::fs;
use std::path::{Path, PathBuf};

pub struct ExportResult {
    pub output_path: PathBuf,
    pub removed_chunks: usize,
    pub output_bytes: usize,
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

    // Check existing out_dir before creating anything.
    if is_symlink(out_dir) {
        return Err((
            2,
            format!(
                "Copy-on-Write violation: --out-dir '{}' is a symlink",
                out_dir.display()
            ),
        ));
    }
    if out_dir.exists() {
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
    }

    let raw = fs::read(input).map_err(|e| {
        (
            2,
            format!("failed to read input '{}': {e}", input.display()),
        )
    })?;
    let info = inspect_bytes(&raw).map_err(|e| (1, e))?;

    let (cleaned, removed_chunks) = match info.format {
        ImageFormat::Png => strip_png_metadata(&raw).map_err(|e| (1, e))?,
        ImageFormat::Jpeg => strip_jpeg_metadata(&raw).map_err(|e| (1, e))?,
        ImageFormat::Psd => {
            return Err((
                1,
                "refusing to export raw PSD to public directory (convert to PNG/JPEG first)"
                    .to_string(),
            ));
        }
    };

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

    Ok(ExportResult {
        output_path,
        removed_chunks,
        output_bytes: cleaned.len(),
    })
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
        if pos + total > data.len() {
            return Err("truncated PNG chunk during strip".to_string());
        }

        if is_png_metadata_chunk(chunk_type) {
            removed += 1;
        } else {
            out.extend_from_slice(&data[pos..pos + total]);
        }

        pos += total;
        if chunk_type == b"IEND" {
            if pos < data.len() {
                // Discard any trailing bytes appended after IEND.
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
                // Discard any trailing bytes (e.g. appended EXIF/XMP) after EOI.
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
        if seg_len < 2 || pos + seg_len > data.len() {
            return Err("invalid JPEG segment length during strip".to_string());
        }
        let seg_end = pos + seg_len;

        if marker == 0xDA {
            let next_marker = scan_jpeg_entropy_to_marker(data, seg_end)?;
            out.extend_from_slice(&data[marker_start..next_marker]);
            pos = next_marker;
            continue;
        }

        if is_jpeg_metadata_marker(marker) {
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
