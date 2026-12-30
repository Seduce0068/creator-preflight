use creator_preflight::checks::{format_report_human, format_report_json, run_preflight_checks};
use creator_preflight::embargo::{format_embargo_human, format_embargo_json, verify_embargo};
use creator_preflight::export::{export_public, format_export_human, format_export_json};
use creator_preflight::init::{format_init_human, format_init_json, init_project, InitInput};
use creator_preflight::okf::{load_project, load_rights, load_whitelist};
use creator_preflight::provenance::{record_provenance, ProvenanceInput};
use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    let mut args: Vec<String> = Vec::new();
    for raw in env::args_os().skip(1) {
        match raw.into_string() {
            Ok(s) => args.push(s),
            Err(bad) => {
                eprintln!(
                    "error: invalid non-UTF-8 CLI argument '{}'",
                    bad.to_string_lossy()
                );
                process::exit(2);
            }
        }
    }

    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_usage();
        process::exit(0);
    }

    let code = match args[0].as_str() {
        "check" => cmd_check(&args[1..]),
        "verify-embargo" => cmd_verify_embargo(&args[1..]),
        "record-provenance" => cmd_record_provenance(&args[1..]),
        "export-public" => cmd_export_public(&args[1..]),
        "init" => cmd_init(&args[1..]),
        other => {
            eprintln!("error: unknown subcommand '{other}'");
            print_usage();
            2
        }
    };
    process::exit(code);
}

fn next_opt_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    match args.get(*idx) {
        Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v.clone()),
        _ => Err(format!("option '{flag}' requires a value")),
    }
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
        let res: Result<(), String> = match args[i].as_str() {
            "--input" => next_opt_value(args, &mut i, "--input").map(|v| {
                input_path = Some(PathBuf::from(v));
            }),
            "--deliverable" => next_opt_value(args, &mut i, "--deliverable").map(|v| {
                deliverable_id = Some(v);
            }),
            "--rights" => next_opt_value(args, &mut i, "--rights").map(|v| {
                rights_path = Some(PathBuf::from(v));
            }),
            "--whitelist" => next_opt_value(args, &mut i, "--whitelist").map(|v| {
                whitelist_path = Some(PathBuf::from(v));
            }),
            "--json" => {
                json = true;
                Ok(())
            }
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
                Ok(())
            }
            other => Err(format!("unexpected argument '{other}'")),
        };
        if let Err(e) = res {
            eprintln!("error: {e}");
            return 2;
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
    let mut rights_path: Option<PathBuf> = None;
    let mut now_override: Option<String> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        let res: Result<(), String> = match args[i].as_str() {
            "--rights" => next_opt_value(args, &mut i, "--rights").map(|v| {
                rights_path = Some(PathBuf::from(v));
            }),
            "--now" => next_opt_value(args, &mut i, "--now").map(|v| {
                now_override = Some(v);
            }),
            "--json" => {
                json = true;
                Ok(())
            }
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
                Ok(())
            }
            other => Err(format!("unexpected argument '{other}'")),
        };
        if let Err(e) = res {
            eprintln!("error: {e}");
            return 2;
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

    match verify_embargo(&project, rights.as_ref(), now_override.as_deref()) {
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
        let res: Result<(), String> = match args[i].as_str() {
            "--tag" => next_opt_value(args, &mut i, "--tag").map(|v| {
                tag = Some(v);
            }),
            "--master" => next_opt_value(args, &mut i, "--master").map(|v| {
                master_path = Some(PathBuf::from(v));
            }),
            "--timelapse" => next_opt_value(args, &mut i, "--timelapse").map(|v| {
                timelapse_path = Some(PathBuf::from(v));
            }),
            "--tool" => next_opt_value(args, &mut i, "--tool").map(|v| {
                tool_label = Some(v);
            }),
            "--recorded-at" => next_opt_value(args, &mut i, "--recorded-at").map(|v| {
                recorded_at = Some(v);
            }),
            "--out" => next_opt_value(args, &mut i, "--out").map(|v| {
                out_path = PathBuf::from(v);
            }),
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
                Ok(())
            }
            other => Err(format!("unexpected argument '{other}'")),
        };
        if let Err(e) = res {
            eprintln!("error: {e}");
            return 2;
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
    let mut rights_path: Option<PathBuf> = None;
    let mut input_path: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut now_override: Option<String> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        let res: Result<(), String> = match args[i].as_str() {
            "--rights" => next_opt_value(args, &mut i, "--rights").map(|v| {
                rights_path = Some(PathBuf::from(v));
            }),
            "--input" => next_opt_value(args, &mut i, "--input").map(|v| {
                input_path = Some(PathBuf::from(v));
            }),
            "--out-dir" => next_opt_value(args, &mut i, "--out-dir").map(|v| {
                out_dir = Some(PathBuf::from(v));
            }),
            "--now" => next_opt_value(args, &mut i, "--now").map(|v| {
                now_override = Some(v);
            }),
            "--json" => {
                json = true;
                Ok(())
            }
            arg if !arg.starts_with('-') && project_path.is_none() => {
                project_path = Some(PathBuf::from(arg));
                Ok(())
            }
            other => Err(format!("unexpected argument '{other}'")),
        };
        if let Err(e) = res {
            eprintln!("error: {e}");
            return 2;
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

    match export_public(
        &project,
        rights.as_ref(),
        &input_path,
        &out_dir,
        now_override.as_deref(),
    ) {
        Ok(res) => {
            if json {
                println!("{}", format_export_json(&res));
            } else {
                println!("{}", format_export_human(&res));
            }
            0
        }
        Err((code, msg)) => {
            if json {
                println!(
                    "{{\n  \"status\": \"error\",\n  \"code\": {code},\n  \"error\": \"{}\"\n}}",
                    creator_preflight::checks::json_escape(&msg)
                );
            } else {
                eprintln!("error: {msg}");
            }
            code
        }
    }
}

fn cmd_init(args: &[String]) -> i32 {
    let mut target_dir: Option<PathBuf> = None;
    let mut project_id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut client: Option<String> = None;
    let mut visibility = "nda_private".to_string();
    let mut embargo_until = "tbd".to_string();
    let mut generated_at_override: Option<String> = None;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        let res: Result<(), String> = match args[i].as_str() {
            "--project-id" => {
                next_opt_value(args, &mut i, "--project-id").map(|v| project_id = Some(v))
            }
            "--title" => next_opt_value(args, &mut i, "--title").map(|v| title = Some(v)),
            "--client" => next_opt_value(args, &mut i, "--client").map(|v| client = Some(v)),
            "--visibility" => next_opt_value(args, &mut i, "--visibility").map(|v| visibility = v),
            "--embargo-until" => {
                next_opt_value(args, &mut i, "--embargo-until").map(|v| embargo_until = v)
            }
            "--generated-at" => next_opt_value(args, &mut i, "--generated-at")
                .map(|v| generated_at_override = Some(v)),
            "--json" => {
                json = true;
                Ok(())
            }
            arg if !arg.starts_with('-') && target_dir.is_none() => {
                target_dir = Some(PathBuf::from(arg));
                Ok(())
            }
            other => Err(format!("unexpected argument '{other}'")),
        };
        if let Err(e) = res {
            eprintln!("error: {e}");
            return 2;
        }
        i += 1;
    }

    let (Some(target_dir), Some(project_id), Some(title), Some(client)) =
        (target_dir, project_id, title, client)
    else {
        eprintln!("error: init requires <dir> --project-id <id> --title <title> --client <client>");
        return 2;
    };

    match init_project(&InitInput {
        target_dir: &target_dir,
        project_id: &project_id,
        title: &title,
        client: &client,
        visibility: &visibility,
        embargo_until: &embargo_until,
        generated_at_override: generated_at_override.as_deref(),
    }) {
        Ok(report) => {
            if json {
                println!("{}", format_init_json(&report));
            } else {
                println!("{}", format_init_human(&report));
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

fn print_usage() {
    println!(
        "creator-preflight - Zero-dependency preflight checker & embargo gate for creators\n\
         \n\
         USAGE:\n\
           creator-preflight check <project.okf.yaml> --input <file> [--deliverable <id>] [--rights <yaml>] [--whitelist <yaml>] [--json]\n\
           creator-preflight verify-embargo <project.okf.yaml> [--rights <yaml>] [--now <rfc3339>] [--json]\n\
           creator-preflight record-provenance <project.okf.yaml> --tag <tag> --master <file> [--timelapse <file>] [--tool <name>] [--recorded-at <rfc3339>] [--out <provenance.json>]\n\
           creator-preflight export-public <project.okf.yaml> --input <file> --out-dir <dir> [--rights <yaml>] [--now <rfc3339>] [--json]\n\
           creator-preflight init <dir> --project-id <id> --title <title> --client <client> [--visibility nda_private|portfolio_only|public] [--embargo-until <rfc3339|tbd|none>] [--generated-at <rfc3339>] [--json]\n\
         \n\
         EXIT CODES:\n\
           0  PASS / Allowed\n\
           1  FAIL / Denied (spec mismatch, metadata leak, embargo active, unregistered asset)\n\
           2  Configuration, schema, Copy-on-Write, or I/O error"
    );
}
