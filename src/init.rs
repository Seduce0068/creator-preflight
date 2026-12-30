//! Zero-dependency project scaffolder for the 3-layer hybrid creator Git workflow.

use crate::checks::json_escape;
use crate::rfc3339::{now_rfc3339_utc_offset, parse_rfc3339};
use crate::safety::is_symlink;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

const CONTRACT_CHECKLIST_TEMPLATE: &str = include_str!("../templates/contract-checklist.md");

const DEFAULT_GITATTRIBUTES: &str = "\
# 3-layer hybrid Git layout for creator projects
# Layer 1 (text / metadata / scripts / OKF): standard Git
*.md text eol=lf
*.yaml text eol=lf
*.yml text eol=lf
*.json text eol=lf
*.sh text eol=lf
*.ps1 text eol=crlf
*.toml text eol=lf

# Layer 2 (binary masters): Git LFS + lockable to prevent 3-way binary merges
masters/**/*.clip filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.psd filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.psb filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.kra filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.blend filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.cmo3 filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.moc3 filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.ai filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.indd filter=lfs diff=lfs merge=lfs -text lockable
masters/**/*.zip filter=lfs diff=lfs merge=lfs -text lockable
";

const DEFAULT_GITIGNORE: &str = "\
# Temporary working files & caches
work/
*.tmp
*.lock
.DS_Store
Thumbs.db
desktop.ini

# Layer 3 (large media kept outside Git; record SHA-256 + storage pointer in meta/provenance.json)
*.mp4
*.mov
*.mkv
*.avi
*.wav
*.flac
timelapse/
cache/
";

const PROJECT_CHECK_SH: &str = "\
#!/bin/sh
set -eu

# Non-terminal drag-and-drop / right-click wrapper for creator-preflight check.
SCRIPT_DIR=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)
PROJECT_DIR=$(CDPATH= cd -- \"$SCRIPT_DIR/..\" && pwd)

if [ \"$#\" -lt 1 ]; then
  echo \"Usage: $0 <file-to-check>\" >&2
  exit 2
fi

TARGET=\"$1\"
exec creator-preflight check \"$PROJECT_DIR/meta/project.okf.yaml\" \\
  --input \"$TARGET\" \\
  --rights \"$PROJECT_DIR/meta/rights.okf.yaml\" \\
  --whitelist \"$PROJECT_DIR/meta/assets-whitelist.okf.yaml\"
";

const PROJECT_CHECK_PS1: &str = "\
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$Target
)

$ErrorActionPreference = \"Stop\"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectDir = Split-Path -Parent $ScriptDir

& creator-preflight check (Join-Path $ProjectDir \"meta\\project.okf.yaml\") `
    --input $Target `
    --rights (Join-Path $ProjectDir \"meta\\rights.okf.yaml\") `
    --whitelist (Join-Path $ProjectDir \"meta\\assets-whitelist.okf.yaml\")
exit $LASTEXITCODE
";

const PROJECT_README: &str = "\
# Creator Project Workspace (3-Layer Hybrid Git)

- `meta/`: Text metadata (`project.okf.yaml`, `rights.okf.yaml`, `assets-whitelist.okf.yaml`, `contract-checklist.md`, `provenance.json`). Tracked in normal Git.
- `masters/`: Read-only original masters (`.clip`, `.psd`, `.kra`, `.blend`, etc.). Tracked via Git LFS with `lockable`. Commit milestones only (`v1-rough`, `v2-color`, `v3-final`).
- `work/`: Scratch files and temporary exports (ignored by Git).
- `dist/`: Preflight-checked delivery artifacts.
- `public/`: Embargo-cleared, metadata-stripped exports for portfolio/SNS.
- `scripts/`: One-click drag-and-drop wrappers (`check-delivery.sh`, `check-delivery.ps1`).

## Common Commands

```bash
# Check a delivery export
creator-preflight check meta/project.okf.yaml --input dist/example.png --rights meta/rights.okf.yaml --whitelist meta/assets-whitelist.okf.yaml

# Record immutable milestone hash (does not modify master)
creator-preflight record-provenance meta/project.okf.yaml --tag v1-rough --master masters/example.psd --out meta/provenance.json

# Verify embargo before public sync
creator-preflight verify-embargo meta/project.okf.yaml --rights meta/rights.okf.yaml

# Export sanitized image to public/ (only when embargo allows)
creator-preflight export-public meta/project.okf.yaml --rights meta/rights.okf.yaml --input dist/example.png --out-dir public/
```
";

#[derive(Debug, Clone)]
pub struct InitInput<'a> {
    pub target_dir: &'a Path,
    pub project_id: &'a str,
    pub title: &'a str,
    pub client: &'a str,
    pub visibility: &'a str,
    pub embargo_until: &'a str,
    pub generated_at_override: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct InitReport {
    pub target_dir: PathBuf,
    pub project_id: String,
    pub created_dirs: Vec<String>,
    pub created_files: Vec<String>,
}

pub fn init_project(input: &InitInput<'_>) -> Result<InitReport, String> {
    validate_scalar_field("project-id", input.project_id)?;
    validate_scalar_field("title", input.title)?;
    validate_scalar_field("client", input.client)?;

    if !matches!(
        input.visibility,
        "nda_private" | "portfolio_only" | "public"
    ) {
        return Err(format!(
            "invalid --visibility '{}' (must be 'nda_private', 'portfolio_only', or 'public')",
            input.visibility
        ));
    }

    if !input.embargo_until.eq_ignore_ascii_case("none")
        && !input.embargo_until.eq_ignore_ascii_case("tbd")
    {
        let _ = parse_rfc3339(input.embargo_until)?;
    }

    let generated_at = match input.generated_at_override {
        Some(ts) => {
            let _ = parse_rfc3339(ts)?;
            ts.to_string()
        }
        None => now_rfc3339_utc_offset(),
    };

    if is_symlink(input.target_dir) {
        return Err(format!(
            "Copy-on-Write violation: target directory '{}' is a symlink",
            input.target_dir.display()
        ));
    }

    let dirs = ["masters", "work", "dist", "public", "meta", "scripts"];
    let project_yaml = build_project_yaml(input, &generated_at);
    let rights_yaml = build_rights_yaml(input, &generated_at);
    let whitelist_yaml = build_whitelist_yaml(&generated_at);

    let files: [(&str, &str, bool); 9] = [
        (".gitattributes", DEFAULT_GITATTRIBUTES, false),
        (".gitignore", DEFAULT_GITIGNORE, false),
        ("README.md", PROJECT_README, false),
        ("meta/project.okf.yaml", &project_yaml, false),
        ("meta/rights.okf.yaml", &rights_yaml, false),
        ("meta/assets-whitelist.okf.yaml", &whitelist_yaml, false),
        (
            "meta/contract-checklist.md",
            CONTRACT_CHECKLIST_TEMPLATE,
            false,
        ),
        ("scripts/check-delivery.sh", PROJECT_CHECK_SH, true),
        ("scripts/check-delivery.ps1", PROJECT_CHECK_PS1, false),
    ];

    // Fail closed before writing anything if any target file already exists or is a symlink.
    for (rel, _, _) in files {
        let dest = input.target_dir.join(rel);
        if dest.exists() || is_symlink(&dest) {
            return Err(format!(
                "refusing to overwrite existing path '{}'",
                dest.display()
            ));
        }
    }

    fs::create_dir_all(input.target_dir).map_err(|e| {
        format!(
            "failed to create project directory '{}': {e}",
            input.target_dir.display()
        )
    })?;

    let mut created_dirs = Vec::with_capacity(dirs.len());
    for rel in dirs {
        let dir_path = input.target_dir.join(rel);
        if is_symlink(&dir_path) {
            return Err(format!(
                "Copy-on-Write violation: directory '{}' is a symlink",
                dir_path.display()
            ));
        }
        fs::create_dir_all(&dir_path).map_err(|e| {
            format!(
                "failed to create subdirectory '{}': {e}",
                dir_path.display()
            )
        })?;
        created_dirs.push(rel.to_string());
    }

    let mut created_files = Vec::with_capacity(files.len());
    for (rel, content, executable) in files {
        let dest = input.target_dir.join(rel);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|e| format!("failed to create '{}': {e}", dest.display()))?;
        file.write_all(content.as_bytes())
            .map_err(|e| format!("failed to write '{}': {e}", dest.display()))?;
        #[cfg(unix)]
        if executable {
            let mut perms = file
                .metadata()
                .map_err(|e| format!("failed to stat '{}': {e}", dest.display()))?
                .permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&dest, perms)
                .map_err(|e| format!("failed to chmod '{}': {e}", dest.display()))?;
        }
        #[cfg(not(unix))]
        let _ = executable;
        created_files.push(rel.to_string());
    }

    Ok(InitReport {
        target_dir: input.target_dir.to_path_buf(),
        project_id: input.project_id.to_string(),
        created_dirs,
        created_files,
    })
}

pub fn format_init_human(report: &InitReport) -> String {
    format!(
        "[OK] initialized creator project '{}' at {} ({} dirs, {} files)\n  next: git init && git lfs install && edit meta/project.okf.yaml",
        report.project_id,
        report.target_dir.display(),
        report.created_dirs.len(),
        report.created_files.len()
    )
}

pub fn format_init_json(report: &InitReport) -> String {
    let dirs = report
        .created_dirs
        .iter()
        .map(|d| format!("\"{}\"", json_escape(d)))
        .collect::<Vec<_>>()
        .join(",");
    let files = report
        .created_files
        .iter()
        .map(|f| format!("\"{}\"", json_escape(f)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"status\":\"ok\",\"project_id\":\"{}\",\"target_dir\":\"{}\",\"created_dirs\":[{}],\"created_files\":[{}]}}",
        json_escape(&report.project_id),
        json_escape(&report.target_dir.display().to_string()),
        dirs,
        files
    )
}

fn validate_scalar_field(name: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("--{name} must not be empty"));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(format!("--{name} must not contain control characters"));
    }
    Ok(())
}

fn yaml_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn build_project_yaml(input: &InitInput<'_>, generated_at: &str) -> String {
    let prefix = sanitize_prefix(input.project_id);
    [
        "type: Project".to_string(),
        format!("project_id: {}", yaml_quote(input.project_id)),
        format!("title: {}", yaml_quote(input.title)),
        format!("client: {}", yaml_quote(input.client)),
        "status: \"wip\"".to_string(),
        format!("visibility: {}", yaml_quote(input.visibility)),
        format!("embargo_until: {}", yaml_quote(input.embargo_until)),
        "revision_limit: 2".to_string(),
        "revisions_used: 0".to_string(),
        "deliverables:".to_string(),
        "  - id: \"main\"".to_string(),
        format!("    filename_prefix: {}", yaml_quote(&format!("{prefix}_"))),
        "    allowed_extensions: \"png,psd\"".to_string(),
        "    width_px: 3840".to_string(),
        "    height_px: 2160".to_string(),
        "    dpi: 350".to_string(),
        "    color_mode: \"RGB\"".to_string(),
        "    require_alpha: false".to_string(),
        "    max_size_mb: 200".to_string(),
        "    strip_metadata: true".to_string(),
        "generated:".to_string(),
        "  by: \"creator-preflight\"".to_string(),
        format!("  at: {}", yaml_quote(generated_at)),
    ]
    .join("\n")
        + "\n"
}

fn build_rights_yaml(input: &InitInput<'_>, generated_at: &str) -> String {
    let work_id = format!("work-{}", input.project_id);
    [
        "type: RightsRecord".to_string(),
        format!("work_id: {}", yaml_quote(&work_id)),
        format!("project_id: {}", yaml_quote(input.project_id)),
        "copyright_owner: \"creator\"".to_string(),
        "transfer_article_27_28: false".to_string(),
        "moral_rights_waiver: \"limited\"".to_string(),
        "exclusivity: \"exclusive\"".to_string(),
        "credit_required: true".to_string(),
        "portfolio_allowed: false".to_string(),
        format!("embargo_until: {}", yaml_quote(input.embargo_until)),
        "watermark_required: true".to_string(),
        "third_party_assets:".to_string(),
        "  - \"font-source-han-sans\"".to_string(),
        "generated:".to_string(),
        "  by: \"creator-preflight\"".to_string(),
        format!("  at: {}", yaml_quote(generated_at)),
    ]
    .join("\n")
        + "\n"
}

fn build_whitelist_yaml(generated_at: &str) -> String {
    [
        "type: AssetWhitelist".to_string(),
        "assets:".to_string(),
        "  - id: \"font-source-han-sans\"".to_string(),
        "    category: \"font\"".to_string(),
        "    name: \"Source Han Sans\"".to_string(),
        "    license: \"SIL OFL 1.1\"".to_string(),
        "    commercial_ok: true".to_string(),
        "    client_delivery_embed_ok: true".to_string(),
        "    credit_required: false".to_string(),
        "    source_url: \"https://github.com/adobe-fonts/source-han-sans\"".to_string(),
        "generated:".to_string(),
        "  by: \"creator-preflight\"".to_string(),
        format!("  at: {}", yaml_quote(generated_at)),
    ]
    .join("\n")
        + "\n"
}

fn sanitize_prefix(project_id: &str) -> String {
    let mut out = String::with_capacity(project_id.len());
    for c in project_id.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "work".to_string()
    } else {
        out
    }
}
