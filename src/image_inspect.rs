//! Zero-dependency binary header, CRC-32, EOI, 8BIM, and metadata inspector for PNG, JPEG, and PSD.

use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Psd,
}

impl ImageFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Psd => "psd",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImageInfo {
    pub format: ImageFormat,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: Option<u32>,
    pub color_mode: String,
    pub has_alpha: bool,
    pub size_bytes: u64,
    pub metadata_findings: Vec<String>,
}

#[derive(Debug)]
pub enum InspectError {
    Io(io::Error),
    Invalid(String),
}

/// Shared PNG metadata chunk filter used by both inspection and public export stripping.
pub fn is_png_metadata_chunk(chunk_type: &[u8]) -> bool {
    matches!(chunk_type, b"tEXt" | b"iTXt" | b"zTXt" | b"eXIf" | b"tIME")
}

/// Shared JPEG metadata marker filter (all APP1..=APP15 and COM; APP0 JFIF handled separately).
pub fn is_jpeg_metadata_marker(marker: u8) -> bool {
    (0xE1..=0xEF).contains(&marker) || marker == 0xFE
}

/// All JPEG Start-Of-Frame markers (SOF0..=SOF3, SOF5..=SOF7, SOF9..=SOF11, SOF13..=SOF15).
pub fn is_jpeg_sof_marker(marker: u8) -> bool {
    matches!(
        marker,
        0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
    )
}

/// Standard IEEE 802.3 CRC-32 for PNG chunk verification.
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn inspect_file(path: &Path) -> Result<ImageInfo, InspectError> {
    let data = fs::read(path).map_err(InspectError::Io)?;
    inspect_bytes(&data).map_err(InspectError::Invalid)
}

pub fn inspect_bytes(data: &[u8]) -> Result<ImageInfo, String> {
    if data.is_empty() {
        return Err("input file is empty (0 bytes)".to_string());
    }
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        inspect_png(data)
    } else if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xD8 {
        inspect_jpeg(data)
    } else if data.len() >= 26 && &data[..4] == b"8BPS" {
        inspect_psd(data)
    } else {
        Err("unsupported or corrupted image header (expected PNG, JPEG, or PSD)".to_string())
    }
}

fn inspect_png(data: &[u8]) -> Result<ImageInfo, String> {
    let mut pos = 8usize;
    let mut width_px = 0u32;
    let mut height_px = 0u32;
    let mut color_mode = String::new();
    let mut has_alpha = false;
    let mut dpi = None;
    let mut seen_ihdr = false;
    let mut seen_iend = false;
    let mut metadata_findings = Vec::new();

    while pos + 12 <= data.len() {
        let len =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let chunk_type = &data[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start
            .checked_add(len)
            .ok_or_else(|| "PNG chunk length overflow".to_string())?;
        let chunk_end = payload_end
            .checked_add(4)
            .ok_or_else(|| "PNG chunk length overflow".to_string())?;
        if chunk_end > data.len() {
            return Err("truncated PNG chunk".to_string());
        }

        let stored_crc = u32::from_be_bytes([
            data[payload_end],
            data[payload_end + 1],
            data[payload_end + 2],
            data[payload_end + 3],
        ]);
        let computed_crc = crc32_ieee(&data[pos + 4..payload_end]);
        if stored_crc != computed_crc {
            let tag = String::from_utf8_lossy(chunk_type);
            return Err(format!(
                "corrupted PNG chunk '{tag}': CRC mismatch (stored={stored_crc:#010x}, computed={computed_crc:#010x})"
            ));
        }

        let payload = &data[payload_start..payload_end];

        match chunk_type {
            b"IHDR" => {
                if seen_ihdr {
                    return Err("duplicate PNG IHDR chunk".to_string());
                }
                if pos != 8 {
                    return Err("PNG IHDR must be the first chunk".to_string());
                }
                if payload.len() != 13 {
                    return Err("invalid PNG IHDR chunk length".to_string());
                }
                width_px = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                height_px = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let color_type = payload[9];
                match color_type {
                    0 => {
                        color_mode = "GRAY".to_string();
                        has_alpha = false;
                    }
                    2 | 3 => {
                        color_mode = "RGB".to_string();
                        has_alpha = false;
                    }
                    4 => {
                        color_mode = "GRAY".to_string();
                        has_alpha = true;
                    }
                    6 => {
                        color_mode = "RGB".to_string();
                        has_alpha = true;
                    }
                    _ => return Err(format!("unknown PNG color type {color_type}")),
                }
                seen_ihdr = true;
            }
            b"tRNS" => {
                has_alpha = true;
            }
            b"pHYs" => {
                if payload.len() == 9 && payload[8] == 1 {
                    let ppu_x =
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let computed = ((f64::from(ppu_x)) * 0.0254).round() as u32;
                    if computed > 0 {
                        dpi = Some(computed);
                    }
                }
            }
            ct if is_png_metadata_chunk(ct) => {
                let tag = String::from_utf8_lossy(chunk_type);
                if let Some(detail) = scan_sensitive_bytes(payload) {
                    metadata_findings.push(format!("PNG {tag}: {detail}"));
                } else {
                    metadata_findings.push(format!("PNG {tag} metadata chunk present"));
                }
            }
            b"IEND" => {
                if !payload.is_empty() {
                    return Err("invalid PNG IEND chunk (non-empty payload)".to_string());
                }
                seen_iend = true;
                pos = chunk_end;
                if pos < data.len() {
                    let trailing = &data[pos..];
                    if let Some(detail) = scan_sensitive_bytes(trailing) {
                        metadata_findings.push(format!("PNG trailing bytes after IEND: {detail}"));
                    } else {
                        metadata_findings.push(format!(
                            "PNG trailing bytes after IEND ({} bytes)",
                            trailing.len()
                        ));
                    }
                }
                break;
            }
            _ => {}
        }

        pos = chunk_end;
    }

    if !seen_ihdr || !seen_iend || width_px == 0 || height_px == 0 {
        return Err("corrupted PNG structure (missing IHDR or IEND)".to_string());
    }

    Ok(ImageInfo {
        format: ImageFormat::Png,
        width_px,
        height_px,
        dpi,
        color_mode,
        has_alpha,
        size_bytes: data.len() as u64,
        metadata_findings,
    })
}

fn inspect_jpeg(data: &[u8]) -> Result<ImageInfo, String> {
    let mut pos = 2usize;
    let mut width_px = 0u32;
    let mut height_px = 0u32;
    let mut color_mode = String::new();
    let mut dpi = None;
    let mut seen_sof = false;
    let mut seen_eoi = false;
    let mut metadata_findings = Vec::new();

    while pos < data.len() {
        if data[pos] != 0xFF {
            return Err("corrupted JPEG marker stream".to_string());
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            return Err("truncated JPEG marker".to_string());
        }
        let marker = data[pos];
        pos += 1;

        if marker == 0xD9 {
            seen_eoi = true;
            if pos < data.len() {
                let trailing = &data[pos..];
                if let Some(detail) = scan_sensitive_bytes(trailing) {
                    metadata_findings.push(format!("JPEG trailing bytes after EOI: {detail}"));
                } else {
                    metadata_findings.push(format!(
                        "JPEG trailing bytes after EOI ({} bytes)",
                        trailing.len()
                    ));
                }
            }
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if pos + 2 > data.len() {
            return Err("truncated JPEG segment length".to_string());
        }
        let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > data.len() {
            return Err("invalid JPEG segment length".to_string());
        }
        let payload = &data[pos + 2..pos + seg_len];

        match marker {
            0xE0 => {
                if payload.len() >= 14 && &payload[..5] == b"JFIF\0" {
                    let units = payload[7];
                    let x_den = u16::from_be_bytes([payload[8], payload[9]]);
                    if units == 1 && x_den > 0 {
                        dpi = Some(u32::from(x_den));
                    } else if units == 2 && x_den > 0 {
                        dpi = Some((f64::from(x_den) * 2.54).round() as u32);
                    }
                    if payload.len() > 14 || payload[12] != 0 || payload[13] != 0 {
                        metadata_findings.push("JPEG APP0 JFIF contains embedded thumbnail".into());
                    }
                } else {
                    metadata_findings.push("JPEG non-JFIF APP0 segment present".into());
                }
            }
            m if is_jpeg_metadata_marker(m) => {
                let label = format!("marker 0x{m:02X}");
                if let Some(detail) = scan_sensitive_bytes(payload) {
                    metadata_findings.push(format!("JPEG {label}: {detail}"));
                } else {
                    metadata_findings.push(format!("JPEG {label} metadata segment present"));
                }
            }
            m if is_jpeg_sof_marker(m) => {
                if seen_sof {
                    return Err(format!("duplicate JPEG SOF marker 0x{m:02X}"));
                }
                if payload.len() < 6 {
                    return Err(format!(
                        "malformed JPEG SOF marker 0x{m:02X} (payload too short)"
                    ));
                }
                let comps = payload[5];
                if comps == 0 || payload.len() != 6 + 3 * usize::from(comps) {
                    return Err(format!(
                        "malformed JPEG SOF marker 0x{m:02X} (invalid component table length)"
                    ));
                }
                height_px = u32::from(u16::from_be_bytes([payload[1], payload[2]]));
                width_px = u32::from(u16::from_be_bytes([payload[3], payload[4]]));
                color_mode = match comps {
                    1 => "GRAY".to_string(),
                    3 => "RGB".to_string(),
                    4 => "CMYK".to_string(),
                    _ => format!("CH{comps}"),
                };
                seen_sof = true;
            }
            0xDA => {
                pos += seg_len;
                pos = scan_jpeg_entropy_to_marker(data, pos)?;
                continue;
            }
            _ => {}
        }
        pos += seg_len;
    }

    if !seen_sof || width_px == 0 || height_px == 0 || !seen_eoi {
        return Err("corrupted or truncated JPEG (missing SOF dimensions or EOI)".to_string());
    }

    Ok(ImageInfo {
        format: ImageFormat::Jpeg,
        width_px,
        height_px,
        dpi,
        color_mode,
        has_alpha: false,
        size_bytes: data.len() as u64,
        metadata_findings,
    })
}

/// Scans entropy-coded JPEG stream starting at `pos` until a non-stuffed, non-RST marker `0xFF`.
pub fn scan_jpeg_entropy_to_marker(data: &[u8], mut pos: usize) -> Result<usize, String> {
    while pos < data.len() {
        if data[pos] == 0xFF {
            let marker_pos = pos;
            while pos < data.len() && data[pos] == 0xFF {
                pos += 1;
            }
            if pos >= data.len() {
                return Err("truncated JPEG entropy stream".to_string());
            }
            let next = data[pos];
            if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                pos += 1;
                continue;
            }
            return Ok(marker_pos);
        }
        pos += 1;
    }
    Err("truncated JPEG entropy stream (missing EOI)".to_string())
}

fn inspect_psd(data: &[u8]) -> Result<ImageInfo, String> {
    if data.len() < 26 {
        return Err("truncated PSD header".to_string());
    }
    let version = u16::from_be_bytes([data[4], data[5]]);
    if version != 1 && version != 2 {
        return Err(format!("unsupported PSD version {version}"));
    }
    let channels = u16::from_be_bytes([data[12], data[13]]);
    let height_px = u32::from_be_bytes([data[14], data[15], data[16], data[17]]);
    let width_px = u32::from_be_bytes([data[18], data[19], data[20], data[21]]);
    let mode = u16::from_be_bytes([data[24], data[25]]);

    let (color_mode, base_channels) = match mode {
        1 => ("GRAY".to_string(), 1u16),
        3 => ("RGB".to_string(), 3u16),
        4 => ("CMYK".to_string(), 4u16),
        _ => (format!("MODE{mode}"), channels),
    };
    let has_alpha = channels > base_channels;

    if width_px == 0 || height_px == 0 {
        return Err("corrupted PSD dimensions".to_string());
    }

    let mut dpi = None;
    let mut metadata_findings = Vec::new();

    // Require Color Mode Data length + Image Resources (8BIM) length fields.
    if data.len() < 30 {
        return Err("truncated PSD color mode data length".to_string());
    }
    let color_len = u32::from_be_bytes([data[26], data[27], data[28], data[29]]) as usize;
    let res_len_pos = 30usize
        .checked_add(color_len)
        .ok_or_else(|| "PSD color mode data length overflow".to_string())?;
    if res_len_pos > data.len() {
        return Err("truncated PSD color mode data".to_string());
    }
    if res_len_pos + 4 > data.len() {
        return Err("truncated PSD image resources length".to_string());
    }
    let res_len = u32::from_be_bytes([
        data[res_len_pos],
        data[res_len_pos + 1],
        data[res_len_pos + 2],
        data[res_len_pos + 3],
    ]) as usize;
    let res_start = res_len_pos + 4;
    let res_end = res_start
        .checked_add(res_len)
        .ok_or_else(|| "PSD image resources length overflow".to_string())?;
    if res_end > data.len() {
        return Err("truncated PSD image resources section".to_string());
    }
    parse_psd_image_resources(&data[res_start..res_end], &mut dpi, &mut metadata_findings)?;

    if let Some(detail) = scan_sensitive_bytes(data) {
        metadata_findings.push(format!("PSD metadata: {detail}"));
    }

    Ok(ImageInfo {
        format: ImageFormat::Psd,
        width_px,
        height_px,
        dpi,
        color_mode,
        has_alpha,
        size_bytes: data.len() as u64,
        metadata_findings,
    })
}

fn parse_psd_image_resources(
    res: &[u8],
    dpi: &mut Option<u32>,
    metadata_findings: &mut Vec<String>,
) -> Result<(), String> {
    let mut pos = 0usize;
    while pos < res.len() {
        if pos + 6 > res.len() || &res[pos..pos + 4] != b"8BIM" {
            return Err("malformed PSD 8BIM resource header".to_string());
        }
        let res_id = u16::from_be_bytes([res[pos + 4], res[pos + 5]]);
        pos += 6;
        if pos >= res.len() {
            return Err("truncated PSD 8BIM resource name".to_string());
        }
        let name_len = usize::from(res[pos]);
        let padded_name = if (1 + name_len).is_multiple_of(2) {
            1 + name_len
        } else {
            2 + name_len
        };
        pos = pos
            .checked_add(padded_name)
            .ok_or_else(|| "PSD 8BIM name length overflow".to_string())?;
        if pos + 4 > res.len() {
            return Err("truncated PSD 8BIM resource size".to_string());
        }
        let data_len =
            u32::from_be_bytes([res[pos], res[pos + 1], res[pos + 2], res[pos + 3]]) as usize;
        pos += 4;
        let block_end = pos
            .checked_add(data_len)
            .ok_or_else(|| "PSD 8BIM data length overflow".to_string())?;
        if block_end > res.len() {
            return Err("truncated PSD 8BIM resource payload".to_string());
        }
        let block = &res[pos..block_end];
        match res_id {
            0x03ED => {
                if block.len() != 16 {
                    return Err(
                        "invalid PSD 8BIM 0x03ED ResolutionInfo length (expected 16 bytes)"
                            .to_string(),
                    );
                }
                let hres_fixed = u32::from_be_bytes([block[0], block[1], block[2], block[3]]);
                let hres_unit = u16::from_be_bytes([block[4], block[5]]);
                let hres = f64::from(hres_fixed) / 65536.0;
                let computed = match hres_unit {
                    1 => hres.round() as u32,
                    2 => (hres * 2.54).round() as u32,
                    other => {
                        return Err(format!("unsupported PSD ResolutionInfo unit {other}"));
                    }
                };
                if computed > 0 {
                    *dpi = Some(computed);
                }
            }
            0x0404 => metadata_findings.push("PSD 8BIM resource 0x0404 (IPTC-NAA) present".into()),
            0x0422 => metadata_findings.push("PSD 8BIM resource 0x0422 (EXIF 1) present".into()),
            0x0423 => metadata_findings.push("PSD 8BIM resource 0x0423 (EXIF 3) present".into()),
            0x0424 => metadata_findings.push("PSD 8BIM resource 0x0424 (XMP) present".into()),
            _ => {}
        }
        let padded_data = if data_len.is_multiple_of(2) {
            data_len
        } else {
            data_len + 1
        };
        let next_pos = pos
            .checked_add(padded_data)
            .ok_or_else(|| "PSD 8BIM padded data overflow".to_string())?;
        if next_pos > res.len() {
            return Err("truncated PSD 8BIM odd-length padding byte".to_string());
        }
        pos = next_pos;
    }
    Ok(())
}

fn scan_sensitive_bytes(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let patterns = [
        ("/home/", "local Linux home path"),
        ("/Users/", "local macOS user path"),
        ("C:\\Users\\", "local Windows user path"),
        ("GPSLatitude", "GPS coordinates"),
        ("xmp:CreatorTool", "XMP CreatorTool metadata"),
        ("http://ns.adobe.com/xap/1.0/", "XMP metadata packet"),
    ];
    for (needle, label) in patterns {
        if text.contains(needle) {
            return Some(format!("contains {label}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_bytes_rejects_empty_input() {
        let err = inspect_bytes(&[]).unwrap_err();
        assert!(err.contains("empty"), "unexpected error: {err}");
    }

    #[test]
    fn inspect_bytes_rejects_unknown_header() {
        let err = inspect_bytes(b"NOTANIMAGE").unwrap_err();
        assert!(
            err.contains("unsupported or corrupted"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn inspect_png_rejects_truncated_chunk() {
        // Valid PNG signature + IHDR length declares 13 but payload/CRC are cut short.
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.extend_from_slice(&13u32.to_be_bytes()); // length
        data.extend_from_slice(b"IHDR");
        data.extend_from_slice(&[0u8; 5]); // truncated payload
        let err = inspect_bytes(&data).unwrap_err();
        assert!(
            err.contains("truncated PNG chunk") || err.contains("overflow"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn inspect_png_rejects_crc_mismatch() {
        // Minimal IHDR chunk with wrong CRC.
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&1u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&1u32.to_be_bytes()); // height
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth, color type RGB, etc.
        data.extend_from_slice(&13u32.to_be_bytes());
        data.extend_from_slice(&ihdr);
        data.extend_from_slice(&0u32.to_be_bytes()); // bad CRC
        let err = inspect_bytes(&data).unwrap_err();
        assert!(err.contains("CRC mismatch"), "unexpected error: {err}");
    }

    #[test]
    fn inspect_jpeg_rejects_soi_only() {
        let err = inspect_bytes(&[0xFF, 0xD8]).unwrap_err();
        assert!(
            err.contains("SOF") || err.contains("missing") || err.contains("corrupted"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn inspect_jpeg_rejects_truncated_segment() {
        // SOI + APP0 marker but truncated length/payload.
        let data = [0xFF, 0xD8, 0xFF, 0xE0, 0x00];
        let err = inspect_bytes(&data).unwrap_err();
        assert!(
            err.contains("truncated") || err.contains("corrupted") || err.contains("segment"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn inspect_psd_rejects_truncated_header() {
        // Enough bytes to pass top-level header sniff, but too short for PSD header.
        let mut data = b"8BPS".to_vec();
        data.extend_from_slice(&[0u8; 22]); // total 26, passes sniff but PSD parser needs more
        let err = inspect_bytes(&data).unwrap_err();
        assert!(
            err.contains("truncated PSD") || err.contains("header") || err.contains("unsupported"),
            "unexpected error: {err}"
        );
    }
}
