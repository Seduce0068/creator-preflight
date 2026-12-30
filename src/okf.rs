//! Strict fail-closed parser for Phase 1 OKF YAML manifests (Project, RightsRecord, AssetWhitelist).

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
    /// Must be explicit RFC 3339 timestamp, `"tbd"`, or `"none"`. Missing/empty fails closed.
    pub embargo_until: Option<String>,
    pub deliverables: Vec<DeliverableSpec>,
}

#[derive(Debug, Clone, Default)]
pub struct RightsRecord {
    pub work_id: String,
    pub project_id: String,
    pub copyright_owner: String,
    pub portfolio_allowed: Option<bool>,
    pub embargo_until: Option<String>,
    pub third_party_assets: Vec<String>,
}

impl RightsRecord {
    pub fn validate(&self) -> Result<(), String> {
        if self.work_id.is_empty() {
            return Err("rights record missing required field 'work_id'".to_string());
        }
        if self.project_id.is_empty() {
            return Err("rights record missing required field 'project_id'".to_string());
        }
        if self.portfolio_allowed.is_none() {
            return Err("rights record missing required field 'portfolio_allowed'".to_string());
        }
        match self.embargo_until.as_deref() {
            Some(v) if !v.is_empty() => {
                if !v.eq_ignore_ascii_case("none") && !v.eq_ignore_ascii_case("tbd") {
                    crate::rfc3339::parse_rfc3339(v)?;
                }
                Ok(())
            }
            _ => Err("rights record missing required field 'embargo_until' (use RFC 3339, 'tbd', or 'none')".to_string()),
        }
    }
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
    let mut saw_type = false;
    let mut section = "";
    let mut current: Option<DeliverableSpec> = None;

    for (line_no, line) in raw.lines().enumerate() {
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
            section = "";
            let (k, v) = split_kv(trimmed)
                .ok_or_else(|| format!("project line {}: invalid YAML key-value", line_no + 1))?;
            match k {
                "type" => {
                    if v != "Project" {
                        return Err(format!("expected 'type: Project', got '{v}'"));
                    }
                    saw_type = true;
                }
                "project_id" => manifest.project_id = v,
                "title" => manifest.title = v,
                "client" => manifest.client = v,
                "status" => manifest.status = v,
                "visibility" => manifest.visibility = v,
                "embargo_until" => {
                    if v.is_empty() {
                        return Err(format!(
                            "project line {}: 'embargo_until' must not be empty (use RFC 3339, 'tbd', or 'none')",
                            line_no + 1
                        ));
                    }
                    manifest.embargo_until = Some(v);
                }
                "revision_limit" | "revisions_used" => {
                    let _: u32 = v.parse().map_err(|_| {
                        format!(
                            "project line {}: invalid integer for '{k}': '{v}'",
                            line_no + 1
                        )
                    })?;
                }
                "deliverables" => {
                    if !v.is_empty() {
                        return Err(format!(
                            "project line {}: 'deliverables' must be a block list",
                            line_no + 1
                        ));
                    }
                    section = "deliverables";
                }
                "generated" => {
                    section = "generated";
                }
                unknown => {
                    return Err(format!(
                        "project line {}: unknown key '{unknown}' (fail-closed schema)",
                        line_no + 1
                    ));
                }
            }
        } else if section == "deliverables" {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                if let Some(item) = current.take() {
                    manifest.deliverables.push(item);
                }
                let mut item = DeliverableSpec::default();
                let (k, v) = split_kv(rest.trim()).ok_or_else(|| {
                    format!("project line {}: invalid deliverable entry", line_no + 1)
                })?;
                apply_deliverable_kv(&mut item, k, &v, line_no + 1)?;
                current = Some(item);
            } else if let Some(item) = current.as_mut() {
                let (k, v) = split_kv(trimmed).ok_or_else(|| {
                    format!("project line {}: invalid deliverable field", line_no + 1)
                })?;
                apply_deliverable_kv(item, k, &v, line_no + 1)?;
            } else {
                return Err(format!(
                    "project line {}: unexpected indented line under deliverables",
                    line_no + 1
                ));
            }
        } else if section == "generated" {
            let (k, _) = split_kv(trimmed)
                .ok_or_else(|| format!("project line {}: invalid generated field", line_no + 1))?;
            if k != "by" && k != "at" {
                return Err(format!(
                    "project line {}: unknown key 'generated.{k}'",
                    line_no + 1
                ));
            }
        } else {
            return Err(format!(
                "project line {}: unexpected indentation outside known section",
                line_no + 1
            ));
        }
    }

    if let Some(item) = current.take() {
        manifest.deliverables.push(item);
    }

    if !saw_type {
        return Err("project manifest missing required field 'type: Project'".to_string());
    }
    if manifest.project_id.is_empty() {
        return Err("project manifest missing required field 'project_id'".to_string());
    }
    if manifest.visibility.is_empty() {
        return Err("project manifest missing required field 'visibility'".to_string());
    }
    Ok(manifest)
}

fn apply_deliverable_kv(
    spec: &mut DeliverableSpec,
    key: &str,
    val: &str,
    line_no: usize,
) -> Result<(), String> {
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
                    .map_err(|_| format!("project line {line_no}: invalid width_px '{val}'"))?,
            );
        }
        "height_px" => {
            spec.height_px = Some(
                val.parse()
                    .map_err(|_| format!("project line {line_no}: invalid height_px '{val}'"))?,
            );
        }
        "dpi" => {
            spec.dpi = Some(
                val.parse()
                    .map_err(|_| format!("project line {line_no}: invalid dpi '{val}'"))?,
            );
        }
        "color_mode" => spec.color_mode = Some(val.to_ascii_uppercase()),
        "require_alpha" => spec.require_alpha = Some(parse_bool(val, line_no)?),
        "max_size_mb" => {
            spec.max_size_mb = Some(
                val.parse()
                    .map_err(|_| format!("project line {line_no}: invalid max_size_mb '{val}'"))?,
            );
        }
        "strip_metadata" => spec.strip_metadata = parse_bool(val, line_no)?,
        "due_at" => {}
        unknown => {
            return Err(format!(
                "project line {line_no}: unknown deliverable key '{unknown}' (fail-closed schema)"
            ));
        }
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
    let mut saw_type = false;
    let mut section = "";

    for (line_no, line) in raw.lines().enumerate() {
        let cleaned = strip_inline_comment(line);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        let indent = leading_spaces(line);
        if indent == 0 {
            section = "";
            let (k, v) = split_kv(trimmed)
                .ok_or_else(|| format!("rights line {}: invalid YAML key-value", line_no + 1))?;
            match k {
                "type" => {
                    if v != "RightsRecord" {
                        return Err(format!("expected 'type: RightsRecord', got '{v}'"));
                    }
                    saw_type = true;
                }
                "work_id" => rec.work_id = v,
                "project_id" => rec.project_id = v,
                "copyright_owner" => rec.copyright_owner = v,
                "transfer_article_27_28" | "credit_required" | "watermark_required" => {
                    let _ = parse_bool(&v, line_no + 1)?;
                }
                "portfolio_allowed" => {
                    rec.portfolio_allowed = Some(parse_bool(&v, line_no + 1)?);
                }
                "embargo_until" => {
                    if v.is_empty() {
                        return Err(format!(
                            "rights line {}: 'embargo_until' must not be empty (use RFC 3339, 'tbd', or 'none')",
                            line_no + 1
                        ));
                    }
                    rec.embargo_until = Some(v);
                }
                "moral_rights_waiver" | "moral_rights_note" | "exclusivity" | "credit_name" => {}
                "third_party_assets" => {
                    if v.is_empty() {
                        section = "third_party_assets";
                    } else if v.starts_with('[') && v.ends_with(']') {
                        for item in parse_inline_list(&v) {
                            rec.third_party_assets.push(item);
                        }
                    } else {
                        return Err(format!(
                            "rights line {}: invalid 'third_party_assets' value '{v}'",
                            line_no + 1
                        ));
                    }
                }
                "generated" => {
                    section = "generated";
                }
                unknown => {
                    return Err(format!(
                        "rights line {}: unknown key '{unknown}' (fail-closed schema)",
                        line_no + 1
                    ));
                }
            }
        } else if section == "third_party_assets" {
            let rest = trimmed.strip_prefix("- ").ok_or_else(|| {
                format!(
                    "rights line {}: expected '- <asset_id>' under third_party_assets",
                    line_no + 1
                )
            })?;
            let item = unquote(rest.trim());
            if item.is_empty() {
                return Err(format!("rights line {}: empty asset id", line_no + 1));
            }
            rec.third_party_assets.push(item);
        } else if section == "generated" {
            let (k, _) = split_kv(trimmed)
                .ok_or_else(|| format!("rights line {}: invalid generated field", line_no + 1))?;
            if k != "by" && k != "at" {
                return Err(format!(
                    "rights line {}: unknown key 'generated.{k}'",
                    line_no + 1
                ));
            }
        } else {
            return Err(format!(
                "rights line {}: unexpected indentation outside known section",
                line_no + 1
            ));
        }
    }

    if !saw_type {
        return Err("rights record missing required field 'type: RightsRecord'".to_string());
    }
    rec.validate()?;
    Ok(rec)
}

pub fn load_whitelist(path: &Path) -> Result<AssetWhitelist, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read asset whitelist '{}': {e}", path.display()))?;
    parse_whitelist(&raw)
}

pub fn parse_whitelist(raw: &str) -> Result<AssetWhitelist, String> {
    let mut list = AssetWhitelist::default();
    let mut saw_type = false;
    let mut section = "";
    let mut current: Option<WhitelistAsset> = None;

    for (line_no, line) in raw.lines().enumerate() {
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
            section = "";
            let (k, v) = split_kv(trimmed)
                .ok_or_else(|| format!("whitelist line {}: invalid YAML key-value", line_no + 1))?;
            match k {
                "type" => {
                    if v != "AssetWhitelist" {
                        return Err(format!("expected 'type: AssetWhitelist', got '{v}'"));
                    }
                    saw_type = true;
                }
                "assets" => {
                    if !v.is_empty() {
                        return Err(format!(
                            "whitelist line {}: 'assets' must be a block list",
                            line_no + 1
                        ));
                    }
                    section = "assets";
                }
                "generated" => {
                    section = "generated";
                }
                unknown => {
                    return Err(format!(
                        "whitelist line {}: unknown key '{unknown}' (fail-closed schema)",
                        line_no + 1
                    ));
                }
            }
        } else if section == "assets" {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                if let Some(item) = current.take() {
                    list.assets.push(item);
                }
                let mut item = WhitelistAsset::default();
                let (k, v) = split_kv(rest.trim()).ok_or_else(|| {
                    format!("whitelist line {}: invalid asset entry", line_no + 1)
                })?;
                apply_whitelist_kv(&mut item, k, &v, line_no + 1)?;
                current = Some(item);
            } else if let Some(item) = current.as_mut() {
                let (k, v) = split_kv(trimmed).ok_or_else(|| {
                    format!("whitelist line {}: invalid asset field", line_no + 1)
                })?;
                apply_whitelist_kv(item, k, &v, line_no + 1)?;
            } else {
                return Err(format!(
                    "whitelist line {}: unexpected indentation under assets",
                    line_no + 1
                ));
            }
        } else if section == "generated" {
            let (k, _) = split_kv(trimmed).ok_or_else(|| {
                format!("whitelist line {}: invalid generated field", line_no + 1)
            })?;
            if k != "by" && k != "at" {
                return Err(format!(
                    "whitelist line {}: unknown key 'generated.{k}'",
                    line_no + 1
                ));
            }
        } else {
            return Err(format!(
                "whitelist line {}: unexpected indentation outside known section",
                line_no + 1
            ));
        }
    }

    if let Some(item) = current.take() {
        list.assets.push(item);
    }
    if !saw_type {
        return Err("asset whitelist missing required field 'type: AssetWhitelist'".to_string());
    }
    Ok(list)
}

fn apply_whitelist_kv(
    asset: &mut WhitelistAsset,
    key: &str,
    val: &str,
    line_no: usize,
) -> Result<(), String> {
    match key {
        "id" => asset.id = val.to_string(),
        "commercial_ok" => asset.commercial_ok = parse_bool(val, line_no)?,
        "client_delivery_embed_ok" => asset.client_delivery_embed_ok = parse_bool(val, line_no)?,
        "credit_required" => {
            let _ = parse_bool(val, line_no)?;
        }
        "category" | "name" | "license" | "source_url" => {}
        unknown => {
            return Err(format!(
                "whitelist line {line_no}: unknown asset key '{unknown}' (fail-closed schema)"
            ));
        }
    }
    Ok(())
}

fn parse_inline_list(raw: &str) -> Vec<String> {
    let inner = &raw[1..raw.len() - 1];
    inner
        .split(',')
        .map(|s| unquote(s.trim()))
        .filter(|s| !s.is_empty())
        .collect()
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if in_double && escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if in_double => escaped = true,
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
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let mut out = String::with_capacity(s.len() - 2);
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    }
}

fn parse_bool(s: &str, line_no: usize) -> Result<bool, String> {
    match s.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("line {line_no}: invalid boolean '{s}'")),
    }
}
