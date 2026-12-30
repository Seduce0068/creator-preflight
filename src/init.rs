//! Zero-dependency project scaffolder for the 3-layer hybrid creator Git workflow.

use crate::checks::json_escape;
use crate::rfc3339::{now_rfc3339_utc_offset, parse_rfc3339};
use crate::safety::{is_symlink, sanitize_human_text};
use std::env;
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

# Delivery & public exports: keep large binaries on Git LFS
dist/**/*.psd filter=lfs diff=lfs merge=lfs -text
dist/**/*.clip filter=lfs diff=lfs merge=lfs -text
dist/**/*.png filter=lfs diff=lfs merge=lfs -text
dist/**/*.jpg filter=lfs diff=lfs merge=lfs -text
public/**/*.png filter=lfs diff=lfs merge=lfs -text
public/**/*.jpg filter=lfs diff=lfs merge=lfs -text
";

const DEFAULT_GITIGNORE: &str = "\
# Temporary working files & caches (root-anchored so masters/ subfolders stay tracked)
/work/
*.tmp
*.lock
.DS_Store
Thumbs.db
desktop.ini

# Layer 3 (large media kept outside Git; back up externally via NAS/cloud sync)
*.mp4
*.mov
*.mkv
*.avi
*.wav
*.flac
/timelapse/
/cache/
";

const PROJECT_CHECK_SH: &str = "\
#!/bin/sh
set -eu

# Non-terminal drag-and-drop / right-click wrapper for creator-preflight check.
SCRIPT_DIR=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)
PROJECT_DIR=$(CDPATH= cd -- \"$SCRIPT_DIR/..\" && pwd)

if [ \"$#\" -lt 1 ]; then
  echo \"Usage: $0 <file-to-check> [more-files...]\" >&2
  exit 2
fi

if ! command -v creator-preflight >/dev/null 2>&1; then
  echo \"error: creator-preflight not found on PATH (install with: cargo install --path <repo>)\" >&2
  exit 2
fi

MAX_RC=0
for TARGET in \"$@\"; do
  set +e
  creator-preflight check \"$PROJECT_DIR/meta/project.okf.yaml\" \\
    --input \"$TARGET\" \\
    --rights \"$PROJECT_DIR/meta/rights.okf.yaml\" \\
    --whitelist \"$PROJECT_DIR/meta/assets-whitelist.okf.yaml\"
  RC=$?
  set -e
  if [ \"$RC\" -gt \"$MAX_RC\" ]; then
    MAX_RC=$RC
  fi
done
exit \"$MAX_RC\"
";

const PROJECT_CHECK_PS1: &str = "\
param(
    [Parameter(Mandatory = $true, Position = 0, ValueFromRemainingArguments = $true)]
    [string[]]$Targets
)

$ErrorActionPreference = \"Stop\"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectDir = Split-Path -Parent $ScriptDir

if (-not (Get-Command creator-preflight -ErrorAction SilentlyContinue)) {
    Write-Error \"creator-preflight not found on PATH (install with: cargo install --path <repo>)\"
    exit 2
}

$MaxRc = 0
foreach ($Target in $Targets) {
    & creator-preflight check (Join-Path $ProjectDir \"meta\\project.okf.yaml\") `
        --input $Target `
        --rights (Join-Path $ProjectDir \"meta\\rights.okf.yaml\") `
        --whitelist (Join-Path $ProjectDir \"meta\\assets-whitelist.okf.yaml\")
    if ($LASTEXITCODE -gt $MaxRc) {
        $MaxRc = $LASTEXITCODE
    }
}
exit $MaxRc
";

const PROJECT_README: &str = "\
# Creator Project Workspace (3-Layer Hybrid Git)

- `meta/`: Text metadata (`project.okf.yaml`, `rights.okf.yaml`, `assets-whitelist.okf.yaml`, `contract-checklist.md`, `provenance.json`). Tracked in normal Git.
- `masters/`: Read-only original masters (`.clip`, `.psd`, `.kra`, `.blend`, etc.). Tracked via Git LFS with `lockable`. Commit milestones only (`v1-rough`, `v2-color`, `v3-final`).
- `work/`: Scratch files and temporary exports (ignored by Git).
- `dist/`: Preflight-checked delivery artifacts.
- `public/`: Embargo-cleared, metadata-stripped exports for portfolio/SNS.
- `scripts/`: One-click drag-and-drop wrappers (`check-delivery.sh`, `check-delivery.ps1`). Supports multiple dropped files and returns the highest exit code.

## Common Commands

```bash
# Install CLI onto PATH (from creator-preflight repo)
cargo install --path .

# Check one or more delivery exports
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
    if input.target_dir.as_os_str().is_empty()
        || input
            .target_dir
            .to_str()
            .is_some_and(|s| s.trim().is_empty())
    {
        return Err("target directory must not be empty".to_string());
    }
    validate_scalar_field("project-id", input.project_id)?;
    validate_scalar_field("title", input.title)?;
    validate_scalar_field("client", input.client)?;
    validate_scalar_field("embargo-until", input.embargo_until)?;

    if !matches!(
        input.visibility,
        "nda_private" | "portfolio_only" | "public"
    ) {
        return Err(format!(
            "invalid --visibility '{}' (must be 'nda_private', 'portfolio_only', or 'public')",
            sanitize_human_text(input.visibility)
        ));
    }

    if !input.embargo_until.eq_ignore_ascii_case("none")
        && !input.embargo_until.eq_ignore_ascii_case("tbd")
    {
        let _ = parse_rfc3339(input.embargo_until)?;
    }

    let generated_at = match input.generated_at_override {
        Some(ts) => {
            validate_scalar_field("generated-at", ts)?;
            let _ = parse_rfc3339(ts)?;
            ts.to_string()
        }
        None => now_rfc3339_utc_offset(),
    };

    // Validate all ancestor components (and strip trailing slashes so `link/` is caught).
    validate_no_symlink_components(input.target_dir)?;

    let dirs = ["masters", "work", "dist", "public", "meta", "scripts"];
    let project_yaml = build_project_yaml(input, &generated_at);
    let rights_yaml = build_rights_yaml(input, &generated_at);
    let whitelist_yaml = build_whitelist_yaml(&generated_at);
    let checklist_md = render_contract_checklist(&generated_at);

    let files: [(&str, &str, bool); 9] = [
        (".gitattributes", DEFAULT_GITATTRIBUTES, false),
        (".gitignore", DEFAULT_GITIGNORE, false),
        ("README.md", PROJECT_README, false),
        ("meta/project.okf.yaml", &project_yaml, false),
        ("meta/rights.okf.yaml", &rights_yaml, false),
        ("meta/assets-whitelist.okf.yaml", &whitelist_yaml, false),
        ("meta/contract-checklist.md", &checklist_md, false),
        ("scripts/check-delivery.sh", PROJECT_CHECK_SH, true),
        ("scripts/check-delivery.ps1", PROJECT_CHECK_PS1, false),
    ];

    // Preflight all subdirectories and target files before creating anything.
    for rel in dirs {
        let dir_path = input.target_dir.join(rel);
        if is_symlink(&dir_path) {
            return Err(format!(
                "Copy-on-Write violation: directory '{}' is a symlink",
                sanitize_human_text(&dir_path.display().to_string())
            ));
        }
        if dir_path.exists() && !dir_path.is_dir() {
            return Err(format!(
                "refusing to overwrite non-directory path '{}'",
                sanitize_human_text(&dir_path.display().to_string())
            ));
        }
    }
    for (rel, _, _) in files {
        let dest = input.target_dir.join(rel);
        if dest.exists() || is_symlink(&dest) {
            return Err(format!(
                "refusing to overwrite existing path '{}'",
                sanitize_human_text(&dest.display().to_string())
            ));
        }
    }

    let mut created_dir_paths: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<String> = Vec::new();
    let mut created_file_paths: Vec<PathBuf> = Vec::new();
    let mut created_files: Vec<String> = Vec::new();

    if !input.target_dir.exists() {
        create_dirs_tracking_new(input.target_dir, &mut created_dir_paths)?;
    }

    for rel in dirs {
        let dir_path = input.target_dir.join(rel);
        if !dir_path.exists() {
            if let Err(e) = fs::create_dir(&dir_path) {
                rollback_init(&created_file_paths, &created_dir_paths);
                return Err(format!(
                    "failed to create subdirectory '{}': {e}",
                    sanitize_human_text(&dir_path.display().to_string())
                ));
            }
            created_dir_paths.push(dir_path);
            created_dirs.push(rel.to_string());
        }
    }

    for (rel, content, executable) in files {
        let dest = input.target_dir.join(rel);
        let write_res: Result<(), String> = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .map_err(|e| format!("failed to create '{}': {e}", dest.display()))?;
            created_file_paths.push(dest.clone());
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
            Ok(())
        })();
        if let Err(e) = write_res {
            rollback_init(&created_file_paths, &created_dir_paths);
            return Err(sanitize_human_text(&e));
        }
        created_files.push(rel.to_string());
    }

    Ok(InitReport {
        target_dir: input.target_dir.to_path_buf(),
        project_id: input.project_id.to_string(),
        created_dirs,
        created_files,
    })
}

fn create_dirs_tracking_new(target: &Path, created: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut to_create: Vec<PathBuf> = Vec::new();
    let mut cur = Some(target);
    while let Some(dir) = cur {
        if dir.as_os_str().is_empty() || dir.exists() {
            break;
        }
        to_create.push(dir.to_path_buf());
        cur = dir.parent();
    }
    for dir in to_create.into_iter().rev() {
        if let Err(e) = fs::create_dir(&dir) {
            rollback_init(&[], created);
            return Err(format!(
                "failed to create project directory '{}': {e}",
                sanitize_human_text(&dir.display().to_string())
            ));
        }
        created.push(dir);
    }
    Ok(())
}

fn rollback_init(files: &[PathBuf], dirs: &[PathBuf]) {
    for f in files.iter().rev() {
        if let Err(e) = fs::remove_file(f) {
            eprintln!(
                "[WARN] rollback failed to remove file '{}': {e}",
                sanitize_human_text(&f.display().to_string())
            );
        }
    }
    for d in dirs.iter().rev() {
        if let Err(e) = fs::remove_dir(d) {
            eprintln!(
                "[WARN] rollback failed to remove directory '{}': {e}",
                sanitize_human_text(&d.display().to_string())
            );
        }
    }
}

fn validate_no_symlink_components(path: &Path) -> Result<(), String> {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "Copy-on-Write violation: target path '{}' must not contain '..' components",
            sanitize_human_text(&path.display().to_string())
        ));
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| format!("failed to determine current directory: {e}"))?
            .join(path)
    };
    let mut prefix = PathBuf::new();
    for comp in abs.components() {
        prefix.push(comp);
        match fs::symlink_metadata(&prefix) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "Copy-on-Write violation: path component '{}' is a symlink",
                    sanitize_human_text(&prefix.display().to_string())
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Copy-on-Write violation: failed to inspect path component '{}': {e}",
                    sanitize_human_text(&prefix.display().to_string())
                ));
            }
        }
    }
    Ok(())
}

pub fn format_init_human(report: &InitReport) -> String {
    format!(
        "[OK] initialized creator project '{}' at {} ({} new dirs, {} files)\n  next: cd into the target directory, run `git init`, then `git lfs install`, and review meta/project.okf.yaml & meta/rights.okf.yaml",
        sanitize_human_text(&report.project_id),
        sanitize_human_text(&report.target_dir.display().to_string()),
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

fn render_contract_checklist(generated_at: &str) -> String {
    CONTRACT_CHECKLIST_TEMPLATE
        .replace(
            "at: \"2026-12-30T01:02:00+09:00\"",
            &format!("at: {}", yaml_quote(generated_at)),
        )
        .replace("`project.okf.yaml`", "`meta/project.okf.yaml`")
        .replace("`rights.okf.yaml`", "`meta/rights.okf.yaml`")
        .replace(
            "`assets-whitelist.okf.yaml`",
            "`meta/assets-whitelist.okf.yaml`",
        )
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
    let portfolio_allowed = matches!(input.visibility, "public" | "portfolio_only");
    [
        "type: RightsRecord".to_string(),
        format!("work_id: {}", yaml_quote(&work_id)),
        format!("project_id: {}", yaml_quote(input.project_id)),
        "copyright_owner: \"creator\"".to_string(),
        "transfer_article_27_28: false".to_string(),
        "moral_rights_waiver: \"limited\"".to_string(),
        "exclusivity: \"exclusive\"".to_string(),
        "credit_required: true".to_string(),
        format!("portfolio_allowed: {portfolio_allowed}"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!("cpf-init-unit-{label}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn create_dirs_tracking_new_records_and_rolls_back_ancestors() {
        let root = test_root("ancestors");
        let deep = root.join("a").join("b").join("project");
        let mut created = Vec::new();
        create_dirs_tracking_new(&deep, &mut created).unwrap();
        assert_eq!(created.len(), 3);
        assert_eq!(created[0], root.join("a"));
        assert_eq!(created[1], root.join("a").join("b"));
        assert_eq!(created[2], deep);

        let marker = deep.join("marker.txt");
        fs::write(&marker, b"partial").unwrap();
        rollback_init(&[marker], &created);

        assert!(!deep.exists());
        assert!(!root.join("a").join("b").exists());
        assert!(!root.join("a").exists());
        assert!(root.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn create_dirs_tracking_new_rolls_back_on_existing_file_parent() {
        let root = test_root("parent-file");
        let file = root.join("not-a-dir");
        fs::write(&file, b"x").unwrap();
        let target = file.join("child").join("project");
        let mut created = Vec::new();
        let err = create_dirs_tracking_new(&target, &mut created).unwrap_err();
        assert!(err.contains("failed to create project directory"));
        assert!(created.is_empty());
        assert!(file.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rollback_init_continues_after_missing_entry() {
        let root = test_root("missing-entry");
        let dir = root.join("d");
        fs::create_dir(&dir).unwrap();
        let missing_file = dir.join("already-gone.txt");
        rollback_init(&[missing_file], std::slice::from_ref(&dir));
        assert!(!dir.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn init_project_rejects_empty_and_whitespace_target_dir() {
        for raw in ["", "   ", "\t"] {
            let err = init_project(&InitInput {
                target_dir: Path::new(raw),
                project_id: "p1",
                title: "Title",
                client: "Client",
                visibility: "nda_private",
                embargo_until: "none",
                generated_at_override: Some("2026-12-30T10:00:00+09:00"),
            })
            .unwrap_err();
            assert_eq!(err, "target directory must not be empty");
        }
    }
}
