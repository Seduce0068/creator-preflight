//! Deterministic deliverable preflight checks with clean I/O vs FAIL separation.

use crate::image_inspect::{inspect_file, ImageInfo, InspectError};
use crate::okf::{AssetWhitelist, DeliverableSpec, ProjectManifest, RightsRecord};
use crate::safety::sanitize_human_text;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct CheckItem {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct PreflightReport {
    pub passed: bool,
    pub input_path: String,
    pub deliverable_id: String,
    pub items: Vec<CheckItem>,
}

/// Runs preflight checks. Returns `Err` only for config/schema/I/O errors (CLI exit 2).
pub fn run_preflight_checks(
    project: &ProjectManifest,
    input: &Path,
    deliverable_id: Option<&str>,
    rights: Option<&RightsRecord>,
    whitelist: Option<&AssetWhitelist>,
) -> Result<PreflightReport, String> {
    let spec: &DeliverableSpec = if let Some(id) = deliverable_id {
        project
            .deliverables
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| format!("deliverable id '{id}' not found in project manifest"))?
    } else {
        project
            .deliverables
            .first()
            .ok_or_else(|| "project manifest has no deliverables".to_string())?
    };

    // Fail fast with exit 2 on I/O errors (missing/unreadable input file) before allocating memory.
    let meta = fs::metadata(input)
        .map_err(|e| format!("failed to stat input file '{}': {e}", input.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "input path '{}' is not a regular file",
            input.display()
        ));
    }
    let file_size = meta.len();

    let mut items = Vec::new();

    // 1. Filename checks
    let file_name = input
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("invalid UTF-8 filename '{}'", input.display()))?;

    if let Some(prefix) = &spec.filename_prefix {
        let ok = file_name.starts_with(prefix);
        items.push(CheckItem {
            name: "filename_prefix".to_string(),
            passed: ok,
            detail: if ok {
                format!("'{file_name}' matches prefix '{prefix}'")
            } else {
                format!("'{file_name}' does not start with expected prefix '{prefix}'")
            },
        });
    }

    if !spec.allowed_extensions.is_empty() {
        let ext = input
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let ok = spec.allowed_extensions.iter().any(|e| e == &ext);
        items.push(CheckItem {
            name: "extension".to_string(),
            passed: ok,
            detail: if ok {
                format!("extension '.{ext}' is allowed")
            } else {
                format!(
                    "extension '.{ext}' not in allowed list [{}]",
                    spec.allowed_extensions.join(", ")
                )
            },
        });
    }

    // Check max_size_mb before reading entire file into RAM.
    let mut size_exceeded = false;
    if let Some(max_mb) = spec.max_size_mb {
        let max_bytes = max_mb.saturating_mul(1024 * 1024);
        let ok = file_size <= max_bytes;
        if !ok {
            size_exceeded = true;
        }
        items.push(CheckItem {
            name: "max_size_mb".to_string(),
            passed: ok,
            detail: format!("actual_bytes={file_size} max_bytes={max_bytes}"),
        });
    }

    // 2. Binary image inspection (skip full read if file exceeds max_size_mb)
    if !size_exceeded {
        let info: ImageInfo = match inspect_file(input) {
            Ok(info) => {
                items.push(CheckItem {
                    name: "file_integrity".to_string(),
                    passed: true,
                    detail: format!(
                        "valid {} ({}x{}, {}, {} bytes)",
                        info.format.as_str(),
                        info.width_px,
                        info.height_px,
                        info.color_mode,
                        info.size_bytes
                    ),
                });
                info
            }
            Err(InspectError::Io(e)) => {
                return Err(format!(
                    "failed to read input file '{}': {e}",
                    input.display()
                ));
            }
            Err(InspectError::Invalid(err)) => {
                items.push(CheckItem {
                    name: "file_integrity".to_string(),
                    passed: false,
                    detail: err,
                });
                return Ok(PreflightReport {
                    passed: false,
                    input_path: input.display().to_string(),
                    deliverable_id: spec.id.clone(),
                    items,
                });
            }
        };

        if let Some(expected_w) = spec.width_px {
            let ok = info.width_px == expected_w;
            items.push(CheckItem {
                name: "width_px".to_string(),
                passed: ok,
                detail: format!("actual={} expected={expected_w}", info.width_px),
            });
        }

        if let Some(expected_h) = spec.height_px {
            let ok = info.height_px == expected_h;
            items.push(CheckItem {
                name: "height_px".to_string(),
                passed: ok,
                detail: format!("actual={} expected={expected_h}", info.height_px),
            });
        }

        if let Some(min_dpi) = spec.dpi {
            match info.dpi {
                Some(actual_dpi) => {
                    let ok = actual_dpi >= min_dpi;
                    items.push(CheckItem {
                        name: "dpi".to_string(),
                        passed: ok,
                        detail: format!("actual={actual_dpi} min_required={min_dpi}"),
                    });
                }
                None => {
                    items.push(CheckItem {
                        name: "dpi".to_string(),
                        passed: false,
                        detail: format!("DPI metadata missing (min_required={min_dpi})"),
                    });
                }
            }
        }

        if let Some(expected_mode) = &spec.color_mode {
            let ok = info.color_mode.eq_ignore_ascii_case(expected_mode);
            items.push(CheckItem {
                name: "color_mode".to_string(),
                passed: ok,
                detail: format!("actual={} expected={expected_mode}", info.color_mode),
            });
        }

        if let Some(req_alpha) = spec.require_alpha {
            let ok = !req_alpha || info.has_alpha;
            items.push(CheckItem {
                name: "alpha_channel".to_string(),
                passed: ok,
                detail: format!("has_alpha={} required={req_alpha}", info.has_alpha),
            });
        }

        if spec.strip_metadata {
            let ok = info.metadata_findings.is_empty();
            items.push(CheckItem {
                name: "metadata_hygiene".to_string(),
                passed: ok,
                detail: if ok {
                    "no EXIF/XMP/text/trailing metadata detected".to_string()
                } else {
                    info.metadata_findings.join("; ")
                },
            });
        }
    }

    // 3. Rights linkage & third-party asset whitelist verification
    if let Some(rights_rec) = rights {
        rights_rec.validate()?;
        let id_ok =
            !rights_rec.project_id.is_empty() && rights_rec.project_id == project.project_id;
        items.push(CheckItem {
            name: "rights_project_link".to_string(),
            passed: id_ok,
            detail: if id_ok {
                format!("rights.project_id matches '{}'", project.project_id)
            } else {
                format!(
                    "rights.project_id '{}' does not match project.project_id '{}'",
                    rights_rec.project_id, project.project_id
                )
            },
        });

        match whitelist {
            Some(wl) => {
                let mut failures = Vec::new();
                for asset_id in &rights_rec.third_party_assets {
                    match wl.assets.iter().find(|a| &a.id == asset_id) {
                        None => failures.push(format!("unregistered asset '{asset_id}'")),
                        Some(entry) if !entry.commercial_ok => {
                            failures.push(format!("asset '{asset_id}' has commercial_ok=false"));
                        }
                        Some(entry) if !entry.client_delivery_embed_ok => {
                            failures.push(format!(
                                "asset '{asset_id}' has client_delivery_embed_ok=false"
                            ));
                        }
                        Some(_) => {}
                    }
                }
                let ok = failures.is_empty();
                items.push(CheckItem {
                    name: "third_party_assets".to_string(),
                    passed: ok,
                    detail: if ok {
                        format!(
                            "all {} third-party assets verified in whitelist",
                            rights_rec.third_party_assets.len()
                        )
                    } else {
                        failures.join("; ")
                    },
                });
            }
            None => {
                if !rights_rec.third_party_assets.is_empty() {
                    items.push(CheckItem {
                        name: "third_party_assets".to_string(),
                        passed: false,
                        detail:
                            "rights record lists third_party_assets but --whitelist was omitted"
                                .to_string(),
                    });
                }
            }
        }
    }

    let passed = items.iter().all(|i| i.passed);
    Ok(PreflightReport {
        passed,
        input_path: input.display().to_string(),
        deliverable_id: spec.id.clone(),
        items,
    })
}

pub fn format_report_human(report: &PreflightReport) -> String {
    let mut out = String::new();
    let verdict = if report.passed { "PASS" } else { "FAIL" };
    out.push_str(&format!(
        "[{verdict}] deliverable={} input={}\n",
        sanitize_human_text(&report.deliverable_id),
        sanitize_human_text(&report.input_path)
    ));
    for item in &report.items {
        let mark = if item.passed { "OK" } else { "NG" };
        out.push_str(&format!(
            "  - [{mark}] {}: {}\n",
            sanitize_human_text(&item.name),
            sanitize_human_text(&item.detail)
        ));
    }
    out
}

pub fn format_report_json(report: &PreflightReport) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"passed\": {},\n", report.passed));
    out.push_str(&format!(
        "  \"deliverable_id\": \"{}\",\n",
        json_escape(&report.deliverable_id)
    ));
    out.push_str(&format!(
        "  \"input_path\": \"{}\",\n",
        json_escape(&report.input_path)
    ));
    out.push_str("  \"checks\": [\n");
    for (idx, item) in report.items.iter().enumerate() {
        let comma = if idx + 1 < report.items.len() {
            ","
        } else {
            ""
        };
        out.push_str(&format!(
            "    {{\"name\": \"{}\", \"passed\": {}, \"detail\": \"{}\"}}{comma}\n",
            json_escape(&item.name),
            item.passed,
            json_escape(&item.detail)
        ));
    }
    out.push_str("  ]\n}\n");
    out
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
