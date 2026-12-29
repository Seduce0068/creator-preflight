use creator_preflight::checks::{format_report_human, format_report_json, run_preflight_checks};
use creator_preflight::embargo::{format_embargo_human, format_embargo_json, verify_embargo};
use creator_preflight::export::export_public;
use creator_preflight::okf::{load_project, load_rights, load_whitelist};
use creator_preflight::provenance::{record_provenance, ProvenanceInput};
use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_usage();
        process::exit(0);
    }

    let code = match args[0].as_str() {
        "check" => cmd_check(&args[1..]),
        "verify-embargo" => cmd_verify_embargo(&args[1..]),
        "record-provenance" => cmd_record_provenance(&args[1..]),
        "export-public" => cmd_export_public(&args[1..]),
        other => {
            eprintln!("error: unknown subcommand '{other}'");
            print_usage();
            2
        }
    };
    process::exit(code);
}

fn cmd_check(args: &[String]) -> i32 {
    let mut project_path: Option<PathBuf> = None;
    let mut input_path: Option<PathBuf> = None;
    let mut deliverable_id: Option<String> = None;
    let mut rights_path: Option<PathBuf> = None;
    let mut whitelist_path: Option<PathBuf> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    input_path = Some(PathBuf::from(v));
                }
            }
            "--deliverable" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    deliverable_id = Some(v.clone());
                }
            }
            "--rights" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    rights_path = Some(PathBuf::from(v));
                }
            }
            "--whitelist" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    whitelist_path = Some(PathBuf::from(v));
                }
            }
            "--json" => json = true,
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return 2;
            }
        }
        i += 1;
    }

    let (Some(project_path), Some(input_path)) = (project_path, input_path) else {
        eprintln!("error: check requires <project.okf.yaml> and --input <file>");
        return 2;
    };

    let project = match load_project(&project_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    let rights = match rights_path {
        Some(p) => match load_rights(&p) {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        },
        None => None,
    };
    let whitelist = match whitelist_path {
        Some(p) => match load_whitelist(&p) {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        },
        None => None,
    };

    match run_preflight_checks(
        &project,
        &input_path,
        deliverable_id.as_deref(),
        rights.as_ref(),
        whitelist.as_ref(),
    ) {
        Ok(report) => {
            if json {
                print!("{}", format_report_json(&report));
            } else {
                print!("{}", format_report_human(&report));
            }
            if report.passed {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

fn cmd_verify_embargo(args: &[String]) -> i32 {
    let mut project_path: Option<PathBuf> = None;
    let mut now_override: Option<String> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--now" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    now_override = Some(v.clone());
                }
            }
            "--json" => json = true,
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return 2;
            }
        }
        i += 1;
    }

    let Some(project_path) = project_path else {
        eprintln!("error: verify-embargo requires <project.okf.yaml>");
        return 2;
    };

    let project = match load_project(&project_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    match verify_embargo(&project, now_override.as_deref()) {
        Ok(verdict) => {
            if json {
                print!("{}", format_embargo_json(&verdict));
            } else {
                print!("{}", format_embargo_human(&verdict));
            }
            if verdict.allowed {
                0
            } else {
                1
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

fn cmd_record_provenance(args: &[String]) -> i32 {
    let mut project_path: Option<PathBuf> = None;
    let mut tag: Option<String> = None;
    let mut master_path: Option<PathBuf> = None;
    let mut timelapse_path: Option<PathBuf> = None;
    let mut tool_label: Option<String> = None;
    let mut recorded_at: Option<String> = None;
    let mut out_path: PathBuf = PathBuf::from("provenance.json");

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--tag" => {
                i += 1;
                tag = args.get(i).cloned();
            }
            "--master" => {
                i += 1;
                master_path = args.get(i).map(PathBuf::from);
            }
            "--timelapse" => {
                i += 1;
                timelapse_path = args.get(i).map(PathBuf::from);
            }
            "--tool" => {
                i += 1;
                tool_label = args.get(i).cloned();
            }
            "--recorded-at" => {
                i += 1;
                recorded_at = args.get(i).cloned();
            }
            "--out" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    out_path = PathBuf::from(v);
                }
            }
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return 2;
            }
        }
        i += 1;
    }

    let (Some(project_path), Some(tag), Some(master_path)) = (project_path, tag, master_path)
    else {
        eprintln!(
            "error: record-provenance requires <project.okf.yaml> --tag <tag> --master <file>"
        );
        return 2;
    };

    let project = match load_project(&project_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    let req = ProvenanceInput {
        project: &project,
        tag: &tag,
        master_path: &master_path,
        timelapse_path: timelapse_path.as_deref(),
        tool_label: tool_label.as_deref(),
        recorded_at_override: recorded_at.as_deref(),
        out_path: &out_path,
    };

    match record_provenance(&req) {
        Ok(sha) => {
            println!(
                "[OK] recorded milestone '{}' master_sha256={} -> {}",
                tag,
                sha,
                out_path.display()
            );
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

fn cmd_export_public(args: &[String]) -> i32 {
    let mut project_path: Option<PathBuf> = None;
    let mut input_path: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut now_override: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => {
                i += 1;
                input_path = args.get(i).map(PathBuf::from);
            }
            "--out-dir" => {
                i += 1;
                out_dir = args.get(i).map(PathBuf::from);
            }
            "--now" => {
                i += 1;
                now_override = args.get(i).cloned();
            }
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
            }
            other => {
                eprintln!("error: unexpected argument '{other}'");
                return 2;
            }
        }
        i += 1;
    }

    let (Some(project_path), Some(input_path), Some(out_dir)) = (project_path, input_path, out_dir)
    else {
        eprintln!(
            "error: export-public requires <project.okf.yaml> --input <file> --out-dir <dir>"
        );
        return 2;
    };

    let project = match load_project(&project_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    match export_public(&project, &input_path, &out_dir, now_override.as_deref()) {
        Ok(res) => {
            println!(
                "[OK] exported {} ({} bytes, stripped {} metadata chunks/segments)",
                res.output_path.display(),
                res.output_bytes,
                res.removed_chunks
            );
            0
        }
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            code
        }
    }
}

fn print_usage() {
    println!(
        "creator-preflight - Zero-dependency preflight checker & embargo gate for creators\n\
         \n\
         USAGE:\n\
           creator-preflight check <project.okf.yaml> --input <file> [--deliverable <id>] [--rights <yaml>] [--whitelist <yaml>] [--json]\n\
           creator-preflight verify-embargo <project.okf.yaml> [--now <rfc3339>] [--json]\n\
           creator-preflight record-provenance <project.okf.yaml> --tag <tag> --master <file> [--timelapse <file>] [--tool <name>] [--out <provenance.json>]\n\
           creator-preflight export-public <project.okf.yaml> --input <file> --out-dir <dir> [--now <rfc3339>]\n\
         \n\
         EXIT CODES:\n\
           0  PASS / Allowed\n\
           1  FAIL / Denied (spec mismatch, metadata leak, embargo active, unregistered asset)\n\
           2  Configuration, schema, Copy-on-Write, or I/O error"
    );
}
