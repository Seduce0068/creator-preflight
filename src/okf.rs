//! Zero-dependency parser for Phase 1 OKF YAML manifests (Project, RightsRecord, AssetWhitelist).

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct DeliverableSpec {
    pub id: String,
    pub filename_prefix: Option<String>,
    pub allowed_extensions: Vec<String>,
    pub width_px: Option<u32>,
    pub height_px: Option<u32>,
    pub dpi: Option<u32>,
    pub color_mode: Option<String>,
    pub require_alpha: Option<bool>,
    pub max_size_mb: Option<u64>,
    pub strip_metadata: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ProjectManifest {
    pub project_id: String,
    pub title: String,
    pub client: String,
    pub status: String,
    pub visibility: String,
    pub embargo_until: Option<String>,
    pub deliverables: Vec<DeliverableSpec>,
}

#[derive(Debug, Clone, Default)]
pub struct RightsRecord {
    pub work_id: String,
    pub project_id: String,
    pub copyright_owner: String,
    pub third_party_assets: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WhitelistAsset {
    pub id: String,
    pub commercial_ok: bool,
    pub client_delivery_embed_ok: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AssetWhitelist {
    pub assets: Vec<WhitelistAsset>,
}

pub fn load_project(path: &Path) -> Result<ProjectManifest, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read project manifest '{}': {e}", path.display()))?;
    parse_project(&raw)
}

pub fn parse_project(raw: &str) -> Result<ProjectManifest, String> {
    let mut manifest = ProjectManifest::default();
    let mut in_deliverables = false;
    let mut current: Option<DeliverableSpec> = None;

    for line in raw.lines() {
        let cleaned = strip_inline_comment(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let indent = leading_spaces(line);

        if indent == 0 {
            if let Some(item) = current.take() {
                manifest.deliverables.push(item);
            }
            in_deliverables = false;
            if let Some((k, v)) = split_kv(trimmed) {
                match k {
                    "type" => {
                        if v != "Project" {
                            return Err(format!("expected 'type: Project', got '{v}'"));
                        }
                    }
                    "project_id" => manifest.project_id = v,
                    "title" => manifest.title = v,
                    "client" => manifest.client = v,
                    "status" => manifest.status = v,
                    "visibility" => manifest.visibility = v,
                    "embargo_until" => {
                        if !v.is_empty() {
                            manifest.embargo_until = Some(v);
                        }
                    }
                    "deliverables" => in_deliverables = true,
                    _ => {}
                }
            }
        } else if in_deliverables {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                if let Some(item) = current.take() {
                    manifest.deliverables.push(item);
                }
                let mut item = DeliverableSpec::default();
                if let Some((k, v)) = split_kv(rest.trim()) {
                    apply_deliverable_kv(&mut item, k, &v)?;
                }
                current = Some(item);
            } else if let Some(item) = current.as_mut() {
                if let Some((k, v)) = split_kv(trimmed) {
                    apply_deliverable_kv(item, k, &v)?;
                }
            }
        }
    }

    if let Some(item) = current.take() {
        manifest.deliverables.push(item);
    }

    if manifest.project_id.is_empty() {
        return Err("project manifest missing required field 'project_id'".to_string());
    }
    if manifest.visibility.is_empty() {
        return Err("project manifest missing required field 'visibility'".to_string());
    }
    Ok(manifest)
}

fn apply_deliverable_kv(spec: &mut DeliverableSpec, key: &str, val: &str) -> Result<(), String> {
    match key {
        "id" => spec.id = val.to_string(),
        "filename_prefix" => {
            if !val.is_empty() {
                spec.filename_prefix = Some(val.to_string());
            }
        }
        "allowed_extensions" => {
            spec.allowed_extensions = val
                .split(',')
                .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        "width_px" => {
            spec.width_px = Some(
                val.parse()
                    .map_err(|_| format!("invalid width_px '{val}'"))?,
            );
        }
        "height_px" => {
            spec.height_px = Some(
                val.parse()
                    .map_err(|_| format!("invalid height_px '{val}'"))?,
            );
        }
        "dpi" => {
            spec.dpi = Some(val.parse().map_err(|_| format!("invalid dpi '{val}'"))?);
        }
        "color_mode" => spec.color_mode = Some(val.to_ascii_uppercase()),
        "require_alpha" => spec.require_alpha = Some(parse_bool(val)?),
        "max_size_mb" => {
            spec.max_size_mb = Some(
                val.parse()
                    .map_err(|_| format!("invalid max_size_mb '{val}'"))?,
            );
        }
        "strip_metadata" => spec.strip_metadata = parse_bool(val)?,
        _ => {}
    }
    Ok(())
}

pub fn load_rights(path: &Path) -> Result<RightsRecord, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read rights record '{}': {e}", path.display()))?;
    parse_rights(&raw)
}

pub fn parse_rights(raw: &str) -> Result<RightsRecord, String> {
    let mut rec = RightsRecord::default();
    let mut in_assets = false;

    for line in raw.lines() {
        let cleaned = strip_inline_comment(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let indent = leading_spaces(line);
        if indent == 0 {
            in_assets = false;
            if let Some((k, v)) = split_kv(trimmed) {
                match k {
                    "type" => {
                        if v != "RightsRecord" {
                            return Err(format!("expected 'type: RightsRecord', got '{v}'"));
                        }
                    }
                    "work_id" => rec.work_id = v,
                    "project_id" => rec.project_id = v,
                    "copyright_owner" => rec.copyright_owner = v,
                    "third_party_assets" => in_assets = true,
                    _ => {}
                }
            }
        } else if in_assets {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                let item = unquote(rest.trim());
                if !item.is_empty() {
                    rec.third_party_assets.push(item);
                }
            }
        }
    }

    if rec.work_id.is_empty() {
        return Err("rights record missing required field 'work_id'".to_string());
    }
    Ok(rec)
}

pub fn load_whitelist(path: &Path) -> Result<AssetWhitelist, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read asset whitelist '{}': {e}", path.display()))?;
    parse_whitelist(&raw)
}

pub fn parse_whitelist(raw: &str) -> Result<AssetWhitelist, String> {
    let mut list = AssetWhitelist::default();
    let mut in_assets = false;
    let mut current: Option<WhitelistAsset> = None;

    for line in raw.lines() {
        let cleaned = strip_inline_comment(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let indent = leading_spaces(line);
        if indent == 0 {
            if let Some(item) = current.take() {
                list.assets.push(item);
            }
            in_assets = false;
            if let Some((k, v)) = split_kv(trimmed) {
                match k {
                    "type" => {
                        if v != "AssetWhitelist" {
                            return Err(format!("expected 'type: AssetWhitelist', got '{v}'"));
                        }
                    }
                    "assets" => in_assets = true,
                    _ => {}
                }
            }
        } else if in_assets {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                if let Some(item) = current.take() {
                    list.assets.push(item);
                }
                let mut item = WhitelistAsset::default();
                if let Some((k, v)) = split_kv(rest.trim()) {
                    apply_whitelist_kv(&mut item, k, &v)?;
                }
                current = Some(item);
            } else if let Some(item) = current.as_mut() {
                if let Some((k, v)) = split_kv(trimmed) {
                    apply_whitelist_kv(item, k, &v)?;
                }
            }
        }
    }

    if let Some(item) = current.take() {
        list.assets.push(item);
    }
    Ok(list)
}

fn apply_whitelist_kv(asset: &mut WhitelistAsset, key: &str, val: &str) -> Result<(), String> {
    match key {
        "id" => asset.id = val.to_string(),
        "commercial_ok" => asset.commercial_ok = parse_bool(val)?,
        "client_delivery_embed_ok" => asset.client_delivery_embed_ok = parse_bool(val)?,
        _ => {}
    }
    Ok(())
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'#' if !in_single && !in_double && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => {
                return &line[..i];
            }
            _ => {}
        }
    }
    line
}

fn split_kv(s: &str) -> Option<(&str, String)> {
    let idx = s.find(':')?;
    let key = s[..idx].trim();
    let val = unquote(s[idx + 1..].trim());
    Some((key, val))
}

fn unquote(s: &str) -> String {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

fn parse_bool(s: &str) -> Result<bool, String> {
    match s.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("invalid boolean '{s}'")),
    }
}
