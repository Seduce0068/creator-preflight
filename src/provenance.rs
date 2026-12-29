//! Immutable provenance recorder with CoW guard, OS advisory file locking (bounded std::fs::File::try_lock), strict depth-capped JSON parser, and atomic rename.

use crate::checks::json_escape;
use crate::okf::ProjectManifest;
use crate::rfc3339::{now_rfc3339_utc_offset, parse_rfc3339};
use crate::safety::{atomic_write_replace, is_symlink, same_file_identity};
use crate::sha256::sha256_file_hex;
use std::collections::BTreeMap;
use std::env;
use std::fs::TryLockError;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[cfg(unix)]
const fn o_nofollow_flag() -> i32 {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "powerpc",
            target_arch = "powerpc64",
            target_arch = "m68k"
        )
    ))]
    {
        0o100000
    }
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "riscv32",
            target_arch = "riscv64",
            target_arch = "s390x",
            target_arch = "loongarch64"
        )
    ))]
    {
        0o400000
    }
    #[cfg(all(
        target_os = "android",
        any(target_arch = "aarch64", target_arch = "arm")
    ))]
    {
        0o100000
    }
    #[cfg(all(
        target_os = "android",
        any(target_arch = "x86", target_arch = "x86_64", target_arch = "riscv64")
    ))]
    {
        0o400000
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(not(any(
        all(
            target_os = "linux",
            any(
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "powerpc",
                target_arch = "powerpc64",
                target_arch = "m68k",
                target_arch = "x86",
                target_arch = "x86_64",
                target_arch = "riscv32",
                target_arch = "riscv64",
                target_arch = "s390x",
                target_arch = "loongarch64"
            )
        ),
        all(
            target_os = "android",
            any(
                target_arch = "aarch64",
                target_arch = "arm",
                target_arch = "x86",
                target_arch = "x86_64",
                target_arch = "riscv64"
            )
        ),
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        compile_error!("O_NOFOLLOW constant is not defined for this Unix target");
    }
}

const MAX_JSON_DEPTH: usize = 16;

pub struct ProvenanceInput<'a> {
    pub project: &'a ProjectManifest,
    pub tag: &'a str,
    pub master_path: &'a Path,
    pub timelapse_path: Option<&'a Path>,
    pub tool_label: Option<&'a str>,
    pub recorded_at_override: Option<&'a str>,
    pub out_path: &'a Path,
}

#[derive(Debug, Clone)]
struct Milestone {
    tag: String,
    recorded_at: String,
    master_file: String,
    master_sha256: String,
    timelapse_file: Option<String>,
    timelapse_sha256: Option<String>,
    tool: Option<String>,
}

/// OS-kernel advisory exclusive lock acquired via bounded `File::try_lock()` polling
/// (`flock` on Unix, `LockFileEx` on Windows). Automatically released by the OS kernel
/// on drop or abrupt crash (SIGKILL), with zero stale-lock preemption or unlink races.
struct OsFileLock {
    _file: File,
}

fn lock_path_for(target: &Path) -> PathBuf {
    let mut lock_os = target.as_os_str().to_os_string();
    lock_os.push(".lock");
    PathBuf::from(lock_os)
}

fn open_lock_file_nofollow(lock_path: &Path) -> Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        opts.custom_flags(o_nofollow_flag());
    }
    let file = opts.open(lock_path).map_err(|e| {
        format!(
            "failed to open provenance lock '{}': {e}",
            lock_path.display()
        )
    })?;
    let meta = file.metadata().map_err(|e| {
        format!(
            "failed to stat provenance lock '{}': {e}",
            lock_path.display()
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "Copy-on-Write violation: provenance lock '{}' is not a regular file",
            lock_path.display()
        ));
    }
    Ok(file)
}

impl OsFileLock {
    fn acquire(target: &Path) -> Result<Self, String> {
        Self::acquire_with_timeout(target, LOCK_WAIT_TIMEOUT)
    }

    fn acquire_with_timeout(target: &Path, timeout: Duration) -> Result<Self, String> {
        validate_out_path_ancestors(target)?;
        let lock_path = lock_path_for(target);
        if is_symlink(&lock_path) {
            return Err(format!(
                "Copy-on-Write violation: provenance lock path '{}' is a symlink",
                lock_path.display()
            ));
        }
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to prepare directory for lock '{}': {e}",
                        lock_path.display()
                    )
                })?;
            }
        }
        let file = open_lock_file_nofollow(&lock_path)?;
        let deadline = Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "timed out waiting for OS lock on '{}'",
                            lock_path.display()
                        ));
                    }
                    thread::sleep(LOCK_POLL_INTERVAL);
                }
                Err(TryLockError::Error(e)) => {
                    return Err(format!(
                        "failed to acquire OS lock on '{}': {e}",
                        lock_path.display()
                    ));
                }
            }
        }
    }
}

fn validate_out_path_ancestors(out_path: &Path) -> Result<(), String> {
    let abs = if out_path.is_absolute() {
        out_path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| format!("failed to determine current directory: {e}"))?
            .join(out_path)
    };
    let mut prefix = PathBuf::new();
    for comp in abs.components() {
        prefix.push(comp);
        if is_symlink(&prefix) {
            return Err(format!(
                "Copy-on-Write violation: path component '{}' of --out is a symlink",
                prefix.display()
            ));
        }
    }
    Ok(())
}

pub fn record_provenance(input: &ProvenanceInput<'_>) -> Result<String, String> {
    if input.tag.trim().is_empty() {
        return Err("milestone --tag must not be empty".to_string());
    }

    let lock_path = lock_path_for(input.out_path);
    validate_cow_paths(input, &lock_path)?;
    let recorded_at = match input.recorded_at_override {
        Some(ts) => {
            let _ = parse_rfc3339(ts)?;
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

    let master_name = safe_display_name(input.master_path);
    let (timelapse_file, timelapse_sha256) = match input.timelapse_path {
        Some(tp) => {
            let sha = sha256_file_hex(tp)
                .map_err(|e| format!("failed to hash timelapse file '{}': {e}", tp.display()))?;
            (Some(safe_display_name(tp)), Some(sha))
        }
        None => (None, None),
    };

    let new_milestone = Milestone {
        tag: input.tag.to_string(),
        recorded_at,
        master_file: master_name,
        master_sha256: master_sha.clone(),
        timelapse_file,
        timelapse_sha256,
        tool: input.tool_label.map(ToString::to_string),
    };

    let _lock = OsFileLock::acquire(input.out_path)?;

    // Re-verify ancestors, symlinks, and master/timelapse identity under lock.
    validate_cow_paths(input, &lock_path)?;

    let mut milestones = if input.out_path.exists() {
        let existing = fs::read_to_string(input.out_path).map_err(|e| {
            format!(
                "failed to read existing provenance file '{}': {e}",
                input.out_path.display()
            )
        })?;
        parse_existing_provenance(&existing, &input.project.project_id)?
    } else {
        Vec::new()
    };

    milestones.push(new_milestone);
    let final_json = serialize_provenance(&input.project.project_id, &milestones);
    atomic_write_replace(input.out_path, final_json.as_bytes())?;
    Ok(master_sha)
}

fn safe_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn serialize_provenance(project_id: &str, milestones: &[Milestone]) -> String {
    let mut entries = Vec::with_capacity(milestones.len());
    for m in milestones {
        let mut fields = vec![
            format!("      \"tag\": \"{}\"", json_escape(&m.tag)),
            format!("      \"recorded_at\": \"{}\"", json_escape(&m.recorded_at)),
            format!("      \"master_file\": \"{}\"", json_escape(&m.master_file)),
            format!(
                "      \"master_sha256\": \"{}\"",
                json_escape(&m.master_sha256)
            ),
        ];
        if let (Some(tf), Some(ts)) = (&m.timelapse_file, &m.timelapse_sha256) {
            fields.push(format!("      \"timelapse_file\": \"{}\"", json_escape(tf)));
            fields.push(format!(
                "      \"timelapse_sha256\": \"{}\"",
                json_escape(ts)
            ));
        }
        if let Some(tool) = &m.tool {
            fields.push(format!("      \"tool\": \"{}\"", json_escape(tool)));
        }
        entries.push(format!("    {{\n{}\n    }}", fields.join(",\n")));
    }

    format!(
        "{{\n  \"schema_version\": 1,\n  \"project_id\": \"{}\",\n  \"milestones\": [\n{}\n  ]\n}}\n",
        json_escape(project_id),
        entries.join(",\n")
    )
}

// --- Minimal strict zero-dependency JSON parser for provenance.json ---

#[derive(Debug)]
enum JsonVal {
    Object(BTreeMap<String, JsonVal>),
    Array(Vec<JsonVal>),
    Str(String),
    Int(i64),
    Bool,
    Null,
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_root(mut self) -> Result<JsonVal, String> {
        self.skip_ws();
        let val = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("trailing characters after JSON root".to_string());
        }
        Ok(val)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, String> {
        self.skip_ws();
        let &b = self
            .bytes
            .get(self.pos)
            .ok_or_else(|| "unexpected EOF in JSON".to_string())?;
        match b {
            b'{' => {
                if depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting depth exceeds limit".to_string());
                }
                self.parse_object(depth + 1)
            }
            b'[' => {
                if depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting depth exceeds limit".to_string());
                }
                self.parse_array(depth + 1)
            }
            b'"' => self.parse_string().map(JsonVal::Str),
            b'-' | b'0'..=b'9' => self.parse_int().map(JsonVal::Int),
            b't' => self.consume_lit(b"true").map(|()| JsonVal::Bool),
            b'f' => self.consume_lit(b"false").map(|()| JsonVal::Bool),
            b'n' => self.consume_lit(b"null").map(|()| JsonVal::Null),
            _ => Err(format!("unexpected JSON token at byte {}", self.pos)),
        }
    }

    fn consume_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(format!("invalid JSON literal at byte {}", self.pos))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(format!("expected ':' after JSON key '{key}'"));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            if map.insert(key.clone(), val).is_some() {
                return Err(format!("duplicate JSON key '{key}'"));
            }
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or '}' in JSON object".to_string()),
            }
        }
        Ok(JsonVal::Object(map))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("expected ',' or ']' in JSON array".to_string()),
            }
        }
        Ok(JsonVal::Array(items))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("expected '\"' starting JSON string".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| "truncated JSON escape".to_string())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err("truncated \\uXXXX escape".to_string());
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| "invalid \\uXXXX escape".to_string())?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "invalid \\uXXXX hex".to_string())?;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| "invalid Unicode scalar in \\uXXXX".to_string())?;
                            out.push(ch);
                            self.pos += 4;
                        }
                        _ => return Err("unsupported JSON escape sequence".to_string()),
                    }
                }
                0x00..=0x1F => return Err("unescaped control character in JSON string".to_string()),
                _ => {
                    let rest = std::str::from_utf8(&self.bytes[self.pos - 1..])
                        .map_err(|_| "invalid UTF-8 in JSON string".to_string())?;
                    let ch = rest.chars().next().unwrap();
                    out.push(ch);
                    self.pos += ch.len_utf8() - 1;
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_int(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == digit_start {
            return Err("invalid JSON integer".to_string());
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid JSON integer".to_string())?;
        s.parse::<i64>()
            .map_err(|_| format!("invalid JSON integer '{s}'"))
    }
}

fn parse_existing_provenance(
    raw: &str,
    expected_project_id: &str,
) -> Result<Vec<Milestone>, String> {
    let root = JsonParser::new(raw).parse_root()?;
    let JsonVal::Object(mut obj) = root else {
        return Err("existing provenance.json root must be a JSON object".to_string());
    };

    match obj.remove("schema_version") {
        Some(JsonVal::Int(1)) => {}
        Some(other) => {
            return Err(format!(
                "unsupported provenance.json schema_version: {other:?} (expected 1)"
            ));
        }
        None => return Err("existing provenance.json missing 'schema_version'".to_string()),
    }

    match obj.remove("project_id") {
        Some(JsonVal::Str(pid)) if pid == expected_project_id => {}
        Some(JsonVal::Str(pid)) => {
            return Err(format!(
                "existing provenance.json project_id '{pid}' does not match '{expected_project_id}'"
            ));
        }
        _ => return Err("existing provenance.json missing string 'project_id'".to_string()),
    }

    let milestones_val = obj
        .remove("milestones")
        .ok_or_else(|| "existing provenance.json missing 'milestones'".to_string())?;

    if !obj.is_empty() {
        let extra: Vec<String> = obj.keys().cloned().collect();
        return Err(format!(
            "existing provenance.json contains unexpected top-level keys: {}",
            extra.join(", ")
        ));
    }

    let JsonVal::Array(arr) = milestones_val else {
        return Err("existing provenance.json 'milestones' must be an array".to_string());
    };

    let mut parsed = Vec::with_capacity(arr.len());
    for item in arr {
        let JsonVal::Object(mut m) = item else {
            return Err("each entry in provenance.json 'milestones' must be an object".to_string());
        };
        let tag = take_req_str(&mut m, "tag")?;
        let recorded_at = take_req_str(&mut m, "recorded_at")?;
        let master_file = take_req_str(&mut m, "master_file")?;
        let master_sha256 = take_req_str(&mut m, "master_sha256")?;
        let timelapse_file = take_opt_str(&mut m, "timelapse_file")?;
        let timelapse_sha256 = take_opt_str(&mut m, "timelapse_sha256")?;
        let tool = take_opt_str(&mut m, "tool")?;
        if !m.is_empty() {
            let extra: Vec<String> = m.keys().cloned().collect();
            return Err(format!(
                "unexpected milestone keys in provenance.json: {}",
                extra.join(", ")
            ));
        }
        parsed.push(Milestone {
            tag,
            recorded_at,
            master_file,
            master_sha256,
            timelapse_file,
            timelapse_sha256,
            tool,
        });
    }
    Ok(parsed)
}

fn take_req_str(map: &mut BTreeMap<String, JsonVal>, key: &str) -> Result<String, String> {
    match map.remove(key) {
        Some(JsonVal::Str(s)) => Ok(s),
        _ => Err(format!("provenance milestone missing string field '{key}'")),
    }
}

fn take_opt_str(map: &mut BTreeMap<String, JsonVal>, key: &str) -> Result<Option<String>, String> {
    match map.remove(key) {
        None | Some(JsonVal::Null) => Ok(None),
        Some(JsonVal::Str(s)) => Ok(Some(s)),
        _ => Err(format!(
            "provenance milestone field '{key}' must be a string"
        )),
    }
}

fn validate_cow_paths(input: &ProvenanceInput<'_>, lock_path: &Path) -> Result<(), String> {
    validate_out_path_ancestors(input.out_path)?;
    if is_symlink(input.out_path) {
        return Err(format!(
            "Copy-on-Write violation: --out '{}' is a symlink",
            input.out_path.display()
        ));
    }
    if same_file_identity(input.out_path, input.master_path)
        || same_file_identity(lock_path, input.master_path)
    {
        return Err(
            "Copy-on-Write violation: --out or its lock resolves to the same file as --master"
                .to_string(),
        );
    }
    if let Some(tp) = input.timelapse_path {
        if same_file_identity(input.out_path, tp) || same_file_identity(lock_path, tp) {
            return Err(
                "Copy-on-Write violation: --out or its lock resolves to the same file as --timelapse"
                    .to_string(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(1);

    fn unit_tmp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "creator-preflight-prov-unit-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn open_lock_file_nofollow_rejects_symlink_directly() {
        use std::os::unix::fs::symlink;
        let dir = unit_tmp_dir("nofollow");
        let target = dir.join("real.txt");
        fs::write(&target, b"keep").unwrap();
        let sym = dir.join("prov.json.lock");
        symlink(&target, &sym).unwrap();

        let err = open_lock_file_nofollow(&sym).unwrap_err();
        assert!(err.contains("failed to open provenance lock"));
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn os_file_lock_times_out_when_live_holder_stalls() {
        let dir = unit_tmp_dir("timeout");
        let out_path = dir.join("prov.json");
        let _held = OsFileLock::acquire(&out_path).unwrap();

        let err = OsFileLock::acquire_with_timeout(&out_path, Duration::from_millis(80))
            .err()
            .expect("expected timeout while live lock is held");
        assert!(err.contains("timed out waiting for OS lock"));
        let _ = fs::remove_dir_all(&dir);
    }
}
