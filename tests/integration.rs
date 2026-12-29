use creator_preflight::checks::run_preflight_checks;
use creator_preflight::embargo::verify_embargo;
use creator_preflight::export::export_public;
use creator_preflight::image_inspect::{crc32_ieee, inspect_file};
use creator_preflight::okf::{parse_project, parse_rights, parse_whitelist};
use creator_preflight::provenance::{record_provenance, ProvenanceInput};
use creator_preflight::sha256::sha256_file_hex;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "creator_preflight_test_{}_{}_{}",
        std::process::id(),
        label,
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn png_chunk(chunk_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(chunk_type);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
    out
}

fn build_synthetic_png(
    width: u32,
    height: u32,
    color_type: u8,
    dpi: Option<u32>,
    text_chunk: Option<&[u8]>,
    include_time: bool,
    trailing_after_iend: Option<&[u8]>,
) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(color_type);
    ihdr.push(0);
    ihdr.push(0);
    ihdr.push(0);
    data.extend_from_slice(&png_chunk(b"IHDR", &ihdr));

    if let Some(d) = dpi {
        let ppu = ((f64::from(d)) / 0.0254).round() as u32;
        let mut phys = Vec::with_capacity(9);
        phys.extend_from_slice(&ppu.to_be_bytes());
        phys.extend_from_slice(&ppu.to_be_bytes());
        phys.push(1); // meter
        data.extend_from_slice(&png_chunk(b"pHYs", &phys));
    }

    if let Some(txt) = text_chunk {
        data.extend_from_slice(&png_chunk(b"tEXt", txt));
    }

    if include_time {
        data.extend_from_slice(&png_chunk(b"tIME", &[0x07, 0xEA, 12, 30, 1, 2, 0]));
    }

    data.extend_from_slice(&png_chunk(b"IEND", &[]));
    if let Some(trail) = trailing_after_iend {
        data.extend_from_slice(trail);
    }
    data
}

fn build_synthetic_jpeg(
    width: u16,
    height: u16,
    dpi: u16,
    with_exif: bool,
    with_sos_scan: bool,
    trailing_after_eoi: Option<&[u8]>,
) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    // APP0 JFIF
    let mut jfif = Vec::new();
    jfif.extend_from_slice(b"JFIF\0");
    jfif.extend_from_slice(&[1, 1, 1]); // v1.1, units=inch
    jfif.extend_from_slice(&dpi.to_be_bytes());
    jfif.extend_from_slice(&dpi.to_be_bytes());
    jfif.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&[0xFF, 0xE0]);
    out.extend_from_slice(&((jfif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&jfif);

    if with_exif {
        let exif = b"Exif\0\0/home/artist/secret_project";
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(exif);
    }

    // SOF0 (RGB: 3 components)
    let mut sof = vec![8u8];
    sof.extend_from_slice(&height.to_be_bytes());
    sof.extend_from_slice(&width.to_be_bytes());
    sof.push(3);
    out.extend_from_slice(&[0xFF, 0xC0]);
    out.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&sof);

    if with_sos_scan {
        // Minimal SOS header + byte-stuffed entropy data (0xFF 0x00)
        let sos_header = [1u8, 1, 0, 0, 63, 0];
        out.extend_from_slice(&[0xFF, 0xDA]);
        out.extend_from_slice(&((sos_header.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&sos_header);
        out.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0x56]);
    }

    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    if let Some(trail) = trailing_after_eoi {
        out.extend_from_slice(trail);
    }
    out
}

fn build_synthetic_psd(width: u32, height: u32, channels: u16, mode: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(26);
    out.extend_from_slice(b"8BPS");
    out.extend_from_slice(&1u16.to_be_bytes()); // version 1
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&8u16.to_be_bytes()); // depth
    out.extend_from_slice(&mode.to_be_bytes());
    out
}

#[test]
fn preflight_check_pass_and_fail_cases() {
    let dir = temp_dir("check");
    let project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let rights = parse_rights(include_str!("../templates/rights.okf.yaml")).unwrap();
    let whitelist =
        parse_whitelist(include_str!("../templates/assets-whitelist.okf.yaml")).unwrap();

    // Passing PNG
    let good_png = dir.join("clienta_kv_v1.png");
    fs::write(
        &good_png,
        build_synthetic_png(3840, 2160, 2, Some(350), None, false, None),
    )
    .unwrap();

    let report =
        run_preflight_checks(&project, &good_png, None, Some(&rights), Some(&whitelist)).unwrap();
    assert!(report.passed, "expected pass, got: {:?}", report.items);

    // Failing PNG (wrong dimensions + sensitive tEXt + tIME + unregistered asset + embed denied)
    let bad_png = dir.join("wrong_name.png");
    fs::write(
        &bad_png,
        build_synthetic_png(
            1920,
            1080,
            2,
            Some(72),
            Some(b"Author\0/home/alice/wip"),
            true,
            None,
        ),
    )
    .unwrap();

    // Inline YAML list must be parsed rather than silently skipped
    let inline_rights = parse_rights(
        r#"type: RightsRecord
work_id: "work-2026-001"
project_id: "2026-001-client-a"
third_party_assets: ["font-source-han-sans", "evil-unregistered-font"]
"#,
    )
    .unwrap();
    assert_eq!(inline_rights.third_party_assets.len(), 2);

    let mut strict_whitelist = whitelist.clone();
    strict_whitelist.assets[0].client_delivery_embed_ok = false;

    let bad_report = run_preflight_checks(
        &project,
        &bad_png,
        None,
        Some(&inline_rights),
        Some(&strict_whitelist),
    )
    .unwrap();
    assert!(!bad_report.passed);
    let failed_names: Vec<&str> = bad_report
        .items
        .iter()
        .filter(|i| !i.passed)
        .map(|i| i.name.as_str())
        .collect();
    assert!(failed_names.contains(&"filename_prefix"));
    assert!(failed_names.contains(&"width_px"));
    assert!(failed_names.contains(&"dpi"));
    assert!(failed_names.contains(&"metadata_hygiene"));
    assert!(failed_names.contains(&"third_party_assets"));

    // Mismatched rights.project_id must fail check
    let mut mismatch_rights = rights.clone();
    mismatch_rights.project_id = "other-project".to_string();
    let mismatch_report = run_preflight_checks(
        &project,
        &good_png,
        None,
        Some(&mismatch_rights),
        Some(&whitelist),
    )
    .unwrap();
    assert!(!mismatch_report.passed);
    assert!(mismatch_report
        .items
        .iter()
        .any(|i| i.name == "rights_project_link" && !i.passed));

    // Corrupt PNG CRC must fail inspection
    let mut bad_crc_bytes = build_synthetic_png(3840, 2160, 2, Some(350), None, false, None);
    let last = bad_crc_bytes.len() - 1;
    bad_crc_bytes[last] ^= 0xFF;
    let bad_crc_png = dir.join("clienta_kv_badcrc.png");
    fs::write(&bad_crc_png, bad_crc_bytes).unwrap();
    let crc_report = run_preflight_checks(
        &project,
        &bad_crc_png,
        None,
        Some(&rights),
        Some(&whitelist),
    )
    .unwrap();
    assert!(!crc_report.passed);

    // PSD with metadata beyond 64 KiB must be detected
    let mut big_psd = build_synthetic_psd(3840, 2160, 3, 3);
    big_psd.extend_from_slice(&vec![0u8; 70_000]);
    big_psd.extend_from_slice(b"http://ns.adobe.com/xap/1.0/");
    let big_psd_path = dir.join("clienta_kv_big.psd");
    fs::write(&big_psd_path, big_psd).unwrap();
    let big_psd_info = inspect_file(&big_psd_path).unwrap();
    assert!(!big_psd_info.metadata_findings.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embargo_gate_enforces_visibility_rights_and_fail_closed() {
    let mut project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let mut rights = parse_rights(include_str!("../templates/rights.okf.yaml")).unwrap();

    // Default template is nda_private
    let v1 = verify_embargo(&project, Some(&rights), Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v1.allowed);

    // Switch to public, before embargo (including fractional-second precision)
    project.visibility = "public".to_string();
    let v2 = verify_embargo(
        &project,
        Some(&rights),
        Some("2027-02-28T23:59:59.999+09:00"),
    )
    .unwrap();
    assert!(!v2.allowed);

    // Exact embargo lift timestamp
    let v3 = verify_embargo(&project, Some(&rights), Some("2027-03-01T00:00:00+09:00")).unwrap();
    assert!(v3.allowed);

    // Rights portfolio_allowed=false must deny even after project embargo
    rights.portfolio_allowed = Some(false);
    let v_denied_rights =
        verify_embargo(&project, Some(&rights), Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v_denied_rights.allowed);

    // Later rights.embargo_until must deny even when project embargo passed
    rights.portfolio_allowed = Some(true);
    rights.embargo_until = Some("2029-01-01T00:00:00+09:00".to_string());
    let v_later_rights =
        verify_embargo(&project, Some(&rights), Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v_later_rights.allowed);

    // tbd must fail-closed
    project.embargo_until = Some("tbd".to_string());
    let v4 = verify_embargo(&project, None, Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v4.allowed);

    // Missing embargo_until must fail-closed (Err)
    project.embargo_until = None;
    assert!(verify_embargo(&project, None, Some("2028-01-01T00:00:00+09:00")).is_err());

    // Explicit "none" allows publication when visibility == public
    project.embargo_until = Some("none".to_string());
    let v_none = verify_embargo(&project, None, Some("2026-12-30T00:00:00+09:00")).unwrap();
    assert!(v_none.allowed);

    // Empty embargo_until and unknown typo keys must fail parsing
    assert!(parse_project(
        "type: Project\nproject_id: p1\nvisibility: public\nembargo_until: \"\"\n"
    )
    .is_err());
    assert!(parse_project(
        "type: Project\nproject_id: p1\nvisibility: public\nembargo_untill: 2099-01-01T00:00:00Z\n"
    )
    .is_err());
}

#[test]
fn provenance_records_milestones_and_enforces_cow_and_schema() {
    let dir = temp_dir("provenance");
    let project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let master = dir.join("kv_v1.psd");
    fs::write(&master, build_synthetic_psd(3840, 2160, 4, 4)).unwrap();
    let before_sha = sha256_file_hex(&master).unwrap();

    // CoW: --out pointing to master must be rejected
    let overwrite_master = record_provenance(&ProvenanceInput {
        project: &project,
        tag: "bad",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &master,
    });
    assert!(overwrite_master.is_err());
    assert_eq!(sha256_file_hex(&master).unwrap(), before_sha);

    // Schema guard: existing non-provenance file containing ']' must be rejected
    let bogus = dir.join("not_provenance.txt");
    fs::write(&bogus, "hello [world]").unwrap();
    assert!(record_provenance(&ProvenanceInput {
        project: &project,
        tag: "bad",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &bogus,
    })
    .is_err());

    #[cfg(unix)]
    {
        let symlink_out = dir.join("prov_link.json");
        std::os::unix::fs::symlink(&master, &symlink_out).unwrap();
        assert!(record_provenance(&ProvenanceInput {
            project: &project,
            tag: "bad-link",
            master_path: &master,
            timelapse_path: None,
            tool_label: None,
            recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
            out_path: &symlink_out,
        })
        .is_err());
        assert_eq!(sha256_file_hex(&master).unwrap(), before_sha);
    }

    let prov_path = dir.join("provenance.json");
    let sha1 = record_provenance(&ProvenanceInput {
        project: &project,
        tag: "v1-rough",
        master_path: &master,
        timelapse_path: None,
        tool_label: Some("openIllustration"),
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &prov_path,
    })
    .unwrap();
    assert_eq!(sha1, before_sha);

    let _ = record_provenance(&ProvenanceInput {
        project: &project,
        tag: "v2-final",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T02:00:00+09:00"),
        out_path: &prov_path,
    })
    .unwrap();

    // Master file must remain byte-for-byte unchanged
    assert_eq!(sha256_file_hex(&master).unwrap(), before_sha);

    let content = fs::read_to_string(&prov_path).unwrap();
    assert!(content.contains("\"v1-rough\""));
    assert!(content.contains("\"v2-final\""));
    // Must store basename only, not absolute local directory path
    assert!(content.contains("\"master_file\": \"kv_v1.psd\""));
    assert!(!content.contains(&dir.display().to_string()));

    // Verify PSD inspection detects CMYK
    let psd_info = inspect_file(&master).unwrap();
    assert_eq!(psd_info.color_mode, "CMYK");
    assert_eq!(psd_info.width_px, 3840);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn export_public_enforces_cow_embargo_and_strips_metadata() {
    let dir = temp_dir("export");
    let masters_dir = dir.join("masters");
    let public_dir = dir.join("public");
    fs::create_dir_all(&masters_dir).unwrap();

    let input_png = masters_dir.join("clienta_kv_v1.png");
    fs::write(
        &input_png,
        build_synthetic_png(
            3840,
            2160,
            6,
            Some(350),
            Some(b"Comment\0/home/user/wip"),
            true,
            Some(b"TRAILING_SECRET_AFTER_IEND"),
        ),
    )
    .unwrap();
    let input_sha = sha256_file_hex(&input_png).unwrap();

    let mut project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();

    // 1. Denied while nda_private
    let denied = export_public(
        &project,
        None,
        &input_png,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(denied.err().unwrap().0, 1);

    // 2. Copy-on-Write violation if out_dir == masters_dir or descendant of masters_dir
    project.visibility = "public".to_string();
    let cow = export_public(
        &project,
        None,
        &input_png,
        &masters_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(cow.err().unwrap().0, 2);

    let nested_out = masters_dir.join("nested_public");
    let cow_nested = export_public(
        &project,
        None,
        &input_png,
        &nested_out,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(cow_nested.err().unwrap().0, 2);

    // 2b. Symlink CoW attack: symlink at out_dir/<file_name> pointing back to master
    #[cfg(unix)]
    {
        let attack_dir = dir.join("attack_out");
        fs::create_dir_all(&attack_dir).unwrap();
        let sym_dest = attack_dir.join("clienta_kv_v1.png");
        std::os::unix::fs::symlink(&input_png, &sym_dest).unwrap();
        let sym_err = export_public(
            &project,
            None,
            &input_png,
            &attack_dir,
            Some("2028-01-01T00:00:00+09:00"),
        );
        assert_eq!(sym_err.err().unwrap().0, 2);
        assert_eq!(sha256_file_hex(&input_png).unwrap(), input_sha);
    }

    // 3. Allowed after embargo -> tEXt, tIME, and post-IEND trailing bytes stripped; master untouched
    let ok = export_public(
        &project,
        None,
        &input_png,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(ok.removed_chunks, 3);
    assert_eq!(sha256_file_hex(&input_png).unwrap(), input_sha);

    // No-clobber: second export to same destination fails with exit 2
    let clobber = export_public(
        &project,
        None,
        &input_png,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(clobber.err().unwrap().0, 2);

    let exported_info = inspect_file(&ok.output_path).unwrap();
    assert!(exported_info.metadata_findings.is_empty());
    assert_eq!(exported_info.width_px, 3840);
    assert!(exported_info.has_alpha);

    // 4. JPEG with SOS entropy stream + APP1 EXIF + post-EOI trailing EXIF
    let input_jpg = masters_dir.join("preview.jpg");
    fs::write(
        &input_jpg,
        build_synthetic_jpeg(1600, 900, 300, true, true, Some(b"Exif\0\0POST_EOI_LEAK")),
    )
    .unwrap();
    let jpg_before = inspect_file(&input_jpg).unwrap();
    assert!(jpg_before.metadata_findings.len() >= 2);

    let jpg_ok = export_public(
        &project,
        None,
        &input_jpg,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(jpg_ok.removed_chunks, 2);
    let jpg_after = inspect_file(&jpg_ok.output_path).unwrap();
    assert!(jpg_after.metadata_findings.is_empty());
    assert_eq!(jpg_after.dpi, Some(300));
    let exported_jpg_bytes = fs::read(&jpg_ok.output_path).unwrap();
    assert!(!exported_jpg_bytes
        .windows(13)
        .any(|w| w == b"POST_EOI_LEAK"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_binary_exit_codes_and_error_handling() {
    let bin = env!("CARGO_BIN_EXE_creator-preflight");
    let dir = temp_dir("cli_bin");

    let proj_path = dir.join("project.okf.yaml");
    let pub_proj_yaml = include_str!("../templates/project.okf.yaml")
        .replace("visibility: \"nda_private\"", "visibility: \"public\"");
    fs::write(&proj_path, pub_proj_yaml).unwrap();

    let rights_path = dir.join("rights.okf.yaml");
    fs::write(&rights_path, include_str!("../templates/rights.okf.yaml")).unwrap();

    let whitelist_path = dir.join("whitelist.okf.yaml");
    fs::write(
        &whitelist_path,
        include_str!("../templates/assets-whitelist.okf.yaml"),
    )
    .unwrap();

    let good_png = dir.join("clienta_kv_v1.png");
    fs::write(
        &good_png,
        build_synthetic_png(3840, 2160, 2, Some(350), None, false, None),
    )
    .unwrap();

    // 1. check PASS -> exit 0
    let out_pass = Command::new(bin)
        .args([
            "check",
            proj_path.to_str().unwrap(),
            "--input",
            good_png.to_str().unwrap(),
            "--rights",
            rights_path.to_str().unwrap(),
            "--whitelist",
            whitelist_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out_pass.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out_pass.stdout).contains("\"passed\": true"));

    // 2. check missing input file -> exit 2 (I/O error, not check failure 1)
    let out_missing = Command::new(bin)
        .args([
            "check",
            proj_path.to_str().unwrap(),
            "--input",
            dir.join("does_not_exist.png").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(out_missing.status.code(), Some(2));

    // 3. missing option value -> exit 2
    let out_missing_val = Command::new(bin)
        .args(["check", proj_path.to_str().unwrap(), "--input"])
        .output()
        .unwrap();
    assert_eq!(out_missing_val.status.code(), Some(2));

    // 4. non-ASCII RFC 3339 --now must return exit 2 cleanly (no panic exit 101)
    let out_non_ascii = Command::new(bin)
        .args([
            "verify-embargo",
            proj_path.to_str().unwrap(),
            "--now",
            "あいうえおあいうえおあいうえおあいうえお",
        ])
        .output()
        .unwrap();
    assert_eq!(out_non_ascii.status.code(), Some(2));

    // 5. verify-embargo denied before embargo -> exit 1, allowed after -> exit 0
    let out_deny = Command::new(bin)
        .args([
            "verify-embargo",
            proj_path.to_str().unwrap(),
            "--rights",
            rights_path.to_str().unwrap(),
            "--now",
            "2027-02-01T00:00:00+09:00",
        ])
        .output()
        .unwrap();
    assert_eq!(out_deny.status.code(), Some(1));

    let out_allow = Command::new(bin)
        .args([
            "verify-embargo",
            proj_path.to_str().unwrap(),
            "--rights",
            rights_path.to_str().unwrap(),
            "--now",
            "2027-03-01T00:00:00+09:00",
        ])
        .output()
        .unwrap();
    assert_eq!(out_allow.status.code(), Some(0));

    let _ = fs::remove_dir_all(&dir);
}
