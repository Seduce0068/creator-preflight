//! Embargo & visibility gate for public-sync and public export.

use crate::checks::json_escape;
use crate::okf::ProjectManifest;
use crate::rfc3339::{format_epoch_utc, now_epoch_secs, parse_rfc3339_to_epoch};

#[derive(Debug, Clone)]
pub struct EmbargoVerdict {
    pub allowed: bool,
    pub project_id: String,
    pub visibility: String,
    pub embargo_until: Option<String>,
    pub checked_at: String,
    pub reason: String,
}

pub fn verify_embargo(
    project: &ProjectManifest,
    now_override: Option<&str>,
) -> Result<EmbargoVerdict, String> {
    let now_epoch = match now_override {
        Some(ts) => parse_rfc3339_to_epoch(ts)?,
        None => now_epoch_secs(),
    };
    let checked_at = now_override
        .map(ToString::to_string)
        .unwrap_or_else(|| format_epoch_utc(now_epoch));

    if project.visibility != "public" {
        return Ok(EmbargoVerdict {
            allowed: false,
            project_id: project.project_id.clone(),
            visibility: project.visibility.clone(),
            embargo_until: project.embargo_until.clone(),
            checked_at,
            reason: format!(
                "visibility is '{}' (must be 'public' to publish)",
                project.visibility
            ),
        });
    }

    match project.embargo_until.as_deref() {
        None => Ok(EmbargoVerdict {
            allowed: true,
            project_id: project.project_id.clone(),
            visibility: project.visibility.clone(),
            embargo_until: None,
            checked_at,
            reason: "visibility is 'public' with no embargo".to_string(),
        }),
        Some(raw) if raw.eq_ignore_ascii_case("tbd") => Ok(EmbargoVerdict {
            allowed: false,
            project_id: project.project_id.clone(),
            visibility: project.visibility.clone(),
            embargo_until: Some(raw.to_string()),
            checked_at,
            reason: "embargo_until is 'tbd' (fail-closed)".to_string(),
        }),
        Some(raw) => {
            let embargo_epoch = parse_rfc3339_to_epoch(raw)?;
            if now_epoch >= embargo_epoch {
                Ok(EmbargoVerdict {
                    allowed: true,
                    project_id: project.project_id.clone(),
                    visibility: project.visibility.clone(),
                    embargo_until: Some(raw.to_string()),
                    checked_at,
                    reason: format!("embargo lifted at {raw}"),
                })
            } else {
                Ok(EmbargoVerdict {
                    allowed: false,
                    project_id: project.project_id.clone(),
                    visibility: project.visibility.clone(),
                    embargo_until: Some(raw.to_string()),
                    checked_at,
                    reason: format!("still under embargo until {raw}"),
                })
            }
        }
    }
}

pub fn format_embargo_human(v: &EmbargoVerdict) -> String {
    let status = if v.allowed { "ALLOW" } else { "DENY" };
    format!(
        "[{status}] project={} visibility={} checked_at={} reason={}\n",
        v.project_id, v.visibility, v.checked_at, v.reason
    )
}

pub fn format_embargo_json(v: &EmbargoVerdict) -> String {
    let embargo_json = match &v.embargo_until {
        Some(s) => format!("\"{}\"", json_escape(s)),
        None => "null".to_string(),
    };
    format!(
        "{{\n  \"allowed\": {},\n  \"project_id\": \"{}\",\n  \"visibility\": \"{}\",\n  \"embargo_until\": {embargo_json},\n  \"checked_at\": \"{}\",\n  \"reason\": \"{}\"\n}}\n",
        v.allowed,
        json_escape(&v.project_id),
        json_escape(&v.visibility),
        json_escape(&v.checked_at),
        json_escape(&v.reason)
    )
}
