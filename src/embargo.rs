//! Fail-closed Embargo & visibility gate evaluating both ProjectManifest and optional RightsRecord.

use crate::checks::json_escape;
use crate::okf::{ProjectManifest, RightsRecord};
use crate::rfc3339::{format_epoch_utc, now_timestamp, parse_rfc3339, Timestamp};
use crate::safety::sanitize_human_text;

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
    rights: Option<&RightsRecord>,
    now_override: Option<&str>,
) -> Result<EmbargoVerdict, String> {
    let now_ts: Timestamp = match now_override {
        Some(ts) => parse_rfc3339(ts)?,
        None => now_timestamp(),
    };
    let checked_at = now_override
        .map(ToString::to_string)
        .unwrap_or_else(|| format_epoch_utc(now_ts.secs));

    if let Some(r) = rights {
        r.validate()?;
    }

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

    // Fail-closed: missing project embargo_until is rejected (must explicitly be RFC 3339, "tbd", or "none").
    let proj_embargo = project.embargo_until.as_deref().ok_or_else(|| {
        "project manifest missing 'embargo_until' (fail-closed; set RFC 3339 timestamp, 'tbd', or 'none')"
            .to_string()
    })?;

    if let Some(deny_reason) = eval_embargo_value("project", proj_embargo, now_ts)? {
        return Ok(EmbargoVerdict {
            allowed: false,
            project_id: project.project_id.clone(),
            visibility: project.visibility.clone(),
            embargo_until: Some(proj_embargo.to_string()),
            checked_at,
            reason: deny_reason,
        });
    }

    // Fail-closed enforcement for RightsRecord: project_id, portfolio_allowed, and embargo_until are all required.
    if let Some(r) = rights {
        r.validate()?;
        if r.project_id.is_empty() {
            return Err("rights record missing required 'project_id' (fail-closed)".to_string());
        }
        if r.project_id != project.project_id {
            return Err(format!(
                "rights.project_id '{}' does not match project.project_id '{}'",
                r.project_id, project.project_id
            ));
        }
        let portfolio_allowed = r.portfolio_allowed.ok_or_else(|| {
            "rights record missing required 'portfolio_allowed' (fail-closed)".to_string()
        })?;
        if !portfolio_allowed {
            return Ok(EmbargoVerdict {
                allowed: false,
                project_id: project.project_id.clone(),
                visibility: project.visibility.clone(),
                embargo_until: r
                    .embargo_until
                    .clone()
                    .or_else(|| Some(proj_embargo.to_string())),
                checked_at,
                reason: "rights record sets portfolio_allowed=false".to_string(),
            });
        }
        let rights_embargo = r.embargo_until.as_deref().ok_or_else(|| {
            "rights record missing required 'embargo_until' (fail-closed; set RFC 3339 timestamp, 'tbd', or 'none')"
                .to_string()
        })?;
        if let Some(deny_reason) = eval_embargo_value("rights", rights_embargo, now_ts)? {
            return Ok(EmbargoVerdict {
                allowed: false,
                project_id: project.project_id.clone(),
                visibility: project.visibility.clone(),
                embargo_until: Some(rights_embargo.to_string()),
                checked_at,
                reason: deny_reason,
            });
        }
    }

    Ok(EmbargoVerdict {
        allowed: true,
        project_id: project.project_id.clone(),
        visibility: project.visibility.clone(),
        embargo_until: Some(proj_embargo.to_string()),
        checked_at,
        reason: if proj_embargo.eq_ignore_ascii_case("none") {
            "visibility is 'public' and embargo_until is explicitly 'none'".to_string()
        } else {
            format!("embargo lifted at {proj_embargo}")
        },
    })
}

fn eval_embargo_value(
    source: &str,
    raw: &str,
    now_ts: Timestamp,
) -> Result<Option<String>, String> {
    if raw.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    if raw.eq_ignore_ascii_case("tbd") {
        return Ok(Some(format!(
            "{source} embargo_until is 'tbd' (fail-closed)"
        )));
    }
    let embargo_ts = parse_rfc3339(raw)?;
    if now_ts >= embargo_ts {
        Ok(None)
    } else {
        Ok(Some(format!("{source} still under embargo until {raw}")))
    }
}

pub fn format_embargo_human(v: &EmbargoVerdict) -> String {
    let status = if v.allowed { "ALLOW" } else { "DENY" };
    format!(
        "[{status}] project={} visibility={} checked_at={} reason={}\n",
        sanitize_human_text(&v.project_id),
        sanitize_human_text(&v.visibility),
        sanitize_human_text(&v.checked_at),
        sanitize_human_text(&v.reason)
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
