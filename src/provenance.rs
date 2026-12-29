//! Immutable provenance recorder (appends SHA-256 milestone entries to provenance.json).

use crate::checks::json_escape;
use crate::okf::ProjectManifest;
use crate::rfc3339::{now_rfc3339_utc_offset, parse_rfc3339_to_epoch};
use crate::sha256::sha256_file_hex;
use std::fs;
use std::path::Path;

pub struct ProvenanceInput<'a> {
    pub project: &'a ProjectManifest,
    pub tag: &'a str,
    pub master_path: &'a Path,
    pub timelapse_path: Option<&'a Path>,
    pub tool_label: Option<&'a str>,
    pub recorded_at_override: Option<&'a str>,
    pub out_path: &'a Path,
}

pub fn record_provenance(input: &ProvenanceInput<'_>) -> Result<String, String> {
    if input.tag.trim().is_empty() {
        return Err("milestone --tag must not be empty".to_string());
    }
    let recorded_at = match input.recorded_at_override {
        Some(ts) => {
            let _ = parse_rfc3339_to_epoch(ts)?;
            ts.to_string()
        }
        None => now_rfc3339_utc_offset(),
    };

    let master_sha = sha256_file_hex(input.master_path).map_err(|e| {
        format!(
            "failed to hash master file '{}': {e}",
            input.master_path.display()
        )
    })?;

    let timelapse_entry = match input.timelapse_path {
        Some(tp) => {
            let sha = sha256_file_hex(tp)
                .map_err(|e| format!("failed to hash timelapse file '{}': {e}", tp.display()))?;
            Some((tp.display().to_string(), sha))
        }
        None => None,
    };

    let entry_json = build_entry_json(
        input.tag,
        &recorded_at,
        &input.master_path.display().to_string(),
        &master_sha,
        timelapse_entry.as_ref(),
        input.tool_label,
    );

    let final_json = if input.out_path.exists() {
        let existing = fs::read_to_string(input.out_path).map_err(|e| {
            format!(
                "failed to read existing provenance file '{}': {e}",
                input.out_path.display()
            )
        })?;
        append_milestone_entry(&existing, &entry_json)?
    } else {
        format!(
            "{{\n  \"schema_version\": 1,\n  \"project_id\": \"{}\",\n  \"milestones\": [\n{entry_json}\n  ]\n}}\n",
            json_escape(&input.project.project_id)
        )
    };

    if let Some(parent) = input.out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create parent directory '{}': {e}",
                    parent.display()
                )
            })?;
        }
    }
    fs::write(input.out_path, &final_json).map_err(|e| {
        format!(
            "failed to write provenance file '{}': {e}",
            input.out_path.display()
        )
    })?;

    Ok(master_sha)
}

fn build_entry_json(
    tag: &str,
    recorded_at: &str,
    master_file: &str,
    master_sha256: &str,
    timelapse: Option<&(String, String)>,
    tool_label: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    lines.push("    {".to_string());
    lines.push(format!("      \"tag\": \"{}\",", json_escape(tag)));
    lines.push(format!(
        "      \"recorded_at\": \"{}\",",
        json_escape(recorded_at)
    ));
    lines.push(format!(
        "      \"master_file\": \"{}\",",
        json_escape(master_file)
    ));
    lines.push(format!("      \"master_sha256\": \"{master_sha256}\""));
    if let Some((path, sha)) = timelapse {
        if let Some(last) = lines.last_mut() {
            last.push(',');
        }
        lines.push(format!(
            "      \"timelapse_file\": \"{}\",",
            json_escape(path)
        ));
        lines.push(format!("      \"timelapse_sha256\": \"{sha}\""));
    }
    if let Some(tool) = tool_label {
        if let Some(last) = lines.last_mut() {
            last.push(',');
        }
        lines.push(format!("      \"tool\": \"{}\"", json_escape(tool)));
    }
    lines.push("    }".to_string());
    lines.join("\n")
}

fn append_milestone_entry(existing: &str, entry_json: &str) -> Result<String, String> {
    let close_bracket = existing
        .rfind(']')
        .ok_or_else(|| "existing provenance.json is missing milestones closing ']'".to_string())?;
    let before = &existing[..close_bracket];
    let after = &existing[close_bracket..];

    let trimmed_before = before.trim_end();
    let needs_comma = !trimmed_before.ends_with('[');
    let mut out = String::with_capacity(existing.len() + entry_json.len() + 8);
    out.push_str(trimmed_before);
    if needs_comma {
        out.push(',');
    }
    out.push('\n');
    out.push_str(entry_json);
    out.push_str("\n  ");
    out.push_str(after);
    Ok(out)
}
