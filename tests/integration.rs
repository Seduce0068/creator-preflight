use creator_preflight::checks::run_preflight_checks;
use creator_preflight::embargo::verify_embargo;
use creator_preflight::export::export_public;
use creator_preflight::image_inspect::{crc32_ieee, inspect_bytes, inspect_file};
use creator_preflight::okf::{parse_project, parse_rights, parse_whitelist, RightsRecord};
use creator_preflight::provenance::{record_provenance, ProvenanceInput};
use creator_preflight::sha256::sha256_file_hex;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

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
    with_app0_thumb: bool,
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
    if with_app0_thumb {
        jfif.extend_from_slice(&[1, 1, 0xAA, 0xBB, 0xCC]); // 1x1 RGB thumbnail
    } else {
        jfif.extend_from_slice(&[0, 0]);
    }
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
    sof.extend_from_slice(&[1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    out.extend_from_slice(&[0xFF, 0xC0]);
    out.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&sof);

    if with_sos_scan {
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

fn build_synthetic_psd(
    width: u32,
    height: u32,
    channels: u16,
    mode: u16,
    dpi: Option<u32>,
    include_xmp_8bim: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(b"8BPS");
    out.extend_from_slice(&1u16.to_be_bytes()); // version 1
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&channels.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&8u16.to_be_bytes()); // depth
    out.extend_from_slice(&mode.to_be_bytes());

    // Color Mode Data section (empty)
    out.extend_from_slice(&0u32.to_be_bytes());

    // Image Resources section (8BIM)
    let mut res = Vec::new();
    if let Some(d) = dpi {
        res.extend_from_slice(b"8BIM");
        res.extend_from_slice(&0x03EDu16.to_be_bytes()); // ResolutionInfo
        res.extend_from_slice(&[0, 0]); // empty Pascal string padded to 2 bytes
        let mut info = Vec::new();
        info.extend_from_slice(&(d << 16).to_be_bytes()); // hRes 16.16 fixed
        info.extend_from_slice(&1u16.to_be_bytes()); // hResUnit = px/inch
        info.extend_from_slice(&1u16.to_be_bytes()); // widthUnit
        info.extend_from_slice(&(d << 16).to_be_bytes()); // vRes
        info.extend_from_slice(&1u16.to_be_bytes()); // vResUnit
        info.extend_from_slice(&1u16.to_be_bytes()); // heightUnit
        res.extend_from_slice(&(info.len() as u32).to_be_bytes());
        res.extend_from_slice(&info);
    }
    if include_xmp_8bim {
        res.extend_from_slice(b"8BIM");
        res.extend_from_slice(&0x0424u16.to_be_bytes()); // XMP block
        res.extend_from_slice(&[0, 0]);
        let payload = b"<x:xmpmeta/>";
        res.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        res.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            res.push(0);
        }
    }
    out.extend_from_slice(&(res.len() as u32).to_be_bytes());
    out.extend_from_slice(&res);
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

    // Passing PSD with 8BIM 350 DPI and no metadata blocks
    let good_psd = dir.join("clienta_kv_v1.psd");
    fs::write(
        &good_psd,
        build_synthetic_psd(3840, 2160, 3, 3, Some(350), false),
    )
    .unwrap();
    let psd_report =
        run_preflight_checks(&project, &good_psd, None, Some(&rights), Some(&whitelist)).unwrap();
    assert!(
        psd_report.passed,
        "expected PSD with 8BIM 350 DPI to pass, got: {:?}",
        psd_report.items
    );

    // PSD with 8BIM XMP block (without literal paths) must be flagged
    let xmp_psd = dir.join("clienta_kv_xmp.psd");
    fs::write(
        &xmp_psd,
        build_synthetic_psd(3840, 2160, 3, 3, Some(350), true),
    )
    .unwrap();
    let xmp_info = inspect_file(&xmp_psd).unwrap();
    assert_eq!(xmp_info.dpi, Some(350));
    assert!(xmp_info
        .metadata_findings
        .iter()
        .any(|f| f.contains("0x0424")));

    // Duplicate PNG IHDR and duplicate JPEG SOF0 must be rejected
    let mut dup_png = Vec::new();
    dup_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let ihdr_payload = [0, 0, 0, 10, 0, 0, 0, 10, 8, 2, 0, 0, 0];
    dup_png.extend_from_slice(&png_chunk(b"IHDR", &ihdr_payload));
    dup_png.extend_from_slice(&png_chunk(b"IHDR", &ihdr_payload));
    dup_png.extend_from_slice(&png_chunk(b"IEND", &[]));
    assert!(inspect_bytes(&dup_png).is_err());

    let mut dup_jpg = build_synthetic_jpeg(100, 100, 72, false, false, false, None);
    dup_jpg.truncate(dup_jpg.len() - 2); // strip EOI
    dup_jpg.extend_from_slice(&[0xFF, 0xC0, 0, 8, 8, 0, 50, 0, 50, 3, 0xFF, 0xD9]);
    assert!(inspect_bytes(&dup_jpg).is_err());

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
portfolio_allowed: true
embargo_until: "none"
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

    // Empty rights.project_id must fail-closed with Err (exit 2); mismatched must fail rights_project_link
    let mut empty_pid_rights = rights.clone();
    empty_pid_rights.project_id.clear();
    assert!(run_preflight_checks(
        &project,
        &good_png,
        None,
        Some(&empty_pid_rights),
        Some(&whitelist)
    )
    .is_err());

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
    let mut big_psd = build_synthetic_psd(3840, 2160, 3, 3, Some(350), false);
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

    // Minimal rights record missing project_id/portfolio_allowed/embargo_until must fail-closed
    assert!(parse_rights("type: RightsRecord\nwork_id: w1\n").is_err());
    let incomplete_rights = RightsRecord {
        work_id: "w1".to_string(),
        ..Default::default()
    };

    // Default template is nda_private
    let v1 = verify_embargo(&project, Some(&rights), Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v1.allowed);

    // Switch to public, before embargo (including fractional-second precision)
    project.visibility = "public".to_string();
    assert!(verify_embargo(
        &project,
        Some(&incomplete_rights),
        Some("2028-01-01T00:00:00+09:00")
    )
    .is_err());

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
    fs::write(
        &master,
        build_synthetic_psd(3840, 2160, 4, 4, Some(350), false),
    )
    .unwrap();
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

    // Strict JSON schema guard: schema_version 10 and extra array keys must be rejected
    let bad_ver = dir.join("bad_ver.json");
    fs::write(
        &bad_ver,
        r#"{"schema_version": 10, "project_id": "2026-001-client-a", "milestones": []}"#,
    )
    .unwrap();
    assert!(record_provenance(&ProvenanceInput {
        project: &project,
        tag: "bad",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &bad_ver,
    })
    .is_err());

    let extra_arr = dir.join("extra_arr.json");
    fs::write(
        &extra_arr,
        r#"{"schema_version": 1, "project_id": "2026-001-client-a", "milestones": [], "other": []}"#,
    )
    .unwrap();
    assert!(record_provenance(&ProvenanceInput {
        project: &project,
        tag: "bad",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &extra_arr,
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

    // Concurrent multi-thread provenance recording must not lose updates
    let prov_path = dir.join("provenance.json");
    let mut handles = Vec::new();
    for idx in 0..4 {
        let proj = project.clone();
        let m = master.clone();
        let p = prov_path.clone();
        handles.push(thread::spawn(move || {
            let tag = format!("v{idx}-step");
            record_provenance(&ProvenanceInput {
                project: &proj,
                tag: &tag,
                master_path: &m,
                timelapse_path: None,
                tool_label: Some("openIllustration"),
                recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
                out_path: &p,
            })
            .unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    // Master file must remain byte-for-byte unchanged
    assert_eq!(sha256_file_hex(&master).unwrap(), before_sha);

    let content = fs::read_to_string(&prov_path).unwrap();
    for idx in 0..4 {
        assert!(content.contains(&format!("\"v{idx}-step\"")));
    }
    assert!(content.contains("\"master_file\": \"kv_v1.psd\""));
    assert!(!content.contains(&dir.display().to_string()));

    let psd_info = inspect_file(&master).unwrap();
    assert_eq!(psd_info.color_mode, "CMYK");
    assert_eq!(psd_info.width_px, 3840);
    assert_eq!(psd_info.dpi, Some(350));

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
    assert!(!public_dir.exists());

    // 2. Copy-on-Write violation if out_dir == masters_dir or nonexistent descendant of masters_dir
    project.visibility = "public".to_string();
    let cow = export_public(
        &project,
        None,
        &input_png,
        &masters_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(cow.err().unwrap().0, 2);

    let nested_out = masters_dir.join("nested_public").join("deep");
    let cow_nested = export_public(
        &project,
        None,
        &input_png,
        &nested_out,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(cow_nested.err().unwrap().0, 2);
    // Crucial CoW invariant: rejected export must NOT create any directory inside masters_dir
    assert!(!masters_dir.join("nested_public").exists());

    // 2b. Symlink CoW attacks: symlinked destination AND symlinked parent dir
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

        let sym_parent = dir.join("sym_to_masters");
        std::os::unix::fs::symlink(&masters_dir, &sym_parent).unwrap();
        let sym_nested = sym_parent.join("created_via_link");
        let sym_parent_err = export_public(
            &project,
            None,
            &input_png,
            &sym_nested,
            Some("2028-01-01T00:00:00+09:00"),
        );
        assert_eq!(sym_parent_err.err().unwrap().0, 2);
        assert!(!masters_dir.join("created_via_link").exists());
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

    // 4. JPEG with APP0 JFIF thumbnail + APP1 EXIF + SOS entropy + post-EOI trailing EXIF
    let input_jpg = masters_dir.join("preview.jpg");
    fs::write(
        &input_jpg,
        build_synthetic_jpeg(
            1600,
            900,
            300,
            true,
            true,
            true,
            Some(b"Exif\0\0POST_EOI_LEAK"),
        ),
    )
    .unwrap();
    let jpg_before = inspect_file(&input_jpg).unwrap();
    assert!(jpg_before.metadata_findings.len() >= 3);

    let jpg_ok = export_public(
        &project,
        None,
        &input_jpg,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(jpg_ok.removed_chunks, 3);
    let jpg_after = inspect_file(&jpg_ok.output_path).unwrap();
    assert_eq!(jpg_ok.format.as_str(), "jpeg");
    assert_eq!(jpg_ok.width, 1600);
    assert_eq!(jpg_ok.height, 900);
    assert_eq!(jpg_ok.width, jpg_after.width_px);
    assert_eq!(jpg_ok.height, jpg_after.height_px);
    assert_eq!(
        jpg_ok.bytes_saved,
        jpg_ok.input_bytes.saturating_sub(jpg_ok.output_bytes)
    );
    assert!(jpg_ok.bytes_saved > 0);
    let jpg_json = creator_preflight::export::format_export_json(&jpg_ok);
    assert!(
        jpg_json.contains("\"format\": \"jpeg\""),
        "json: {jpg_json}"
    );
    assert!(jpg_json.contains("\"width\": 1600"), "json: {jpg_json}");
    assert!(jpg_json.contains("\"height\": 900"), "json: {jpg_json}");
    assert!(
        jpg_json.contains(&format!("\"bytes_saved\": {}", jpg_ok.bytes_saved)),
        "json: {jpg_json}"
    );
    assert!(
        jpg_after.metadata_findings.is_empty(),
        "expected clean exported JPEG, got: {:?}",
        jpg_after.metadata_findings
    );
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

#[test]
fn regression_rights_sof_iend_and_stale_lock() {
    let dir = temp_dir("regressions");
    let project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let rights = parse_rights(include_str!("../templates/rights.okf.yaml")).unwrap();
    let whitelist =
        parse_whitelist(include_str!("../templates/assets-whitelist.okf.yaml")).unwrap();

    let good_png = dir.join("clienta_kv_v1.png");
    fs::write(
        &good_png,
        build_synthetic_png(3840, 2160, 2, Some(350), None, false, None),
    )
    .unwrap();

    // 1. Per-field fail-closed RightsRecord checks in run_preflight_checks
    let mut no_work_id = rights.clone();
    no_work_id.work_id.clear();
    assert!(run_preflight_checks(
        &project,
        &good_png,
        None,
        Some(&no_work_id),
        Some(&whitelist)
    )
    .is_err());

    let mut no_portfolio = rights.clone();
    no_portfolio.portfolio_allowed = None;
    assert!(run_preflight_checks(
        &project,
        &good_png,
        None,
        Some(&no_portfolio),
        Some(&whitelist)
    )
    .is_err());

    let mut no_embargo = rights.clone();
    no_embargo.embargo_until = None;
    assert!(run_preflight_checks(
        &project,
        &good_png,
        None,
        Some(&no_embargo),
        Some(&whitelist)
    )
    .is_err());

    // 2. Duplicate JPEG SOF3 (0xC3) and truncated SOF0 must be rejected
    let mut dup_sof3 = build_synthetic_jpeg(100, 100, 72, false, false, false, None);
    dup_sof3.truncate(dup_sof3.len() - 2);
    dup_sof3.extend_from_slice(&[0xFF, 0xC3, 0, 8, 8, 0, 50, 0, 50, 3, 0xFF, 0xD9]);
    assert!(inspect_bytes(&dup_sof3).is_err());

    let short_sof = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 5, 8, 0, 50, 0xFF, 0xD9];
    assert!(inspect_bytes(&short_sof).is_err());

    // 3. Non-empty PNG IEND payload must be rejected
    let mut bad_iend = Vec::new();
    bad_iend.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    bad_iend.extend_from_slice(&png_chunk(
        b"IHDR",
        &[0, 0, 0, 10, 0, 0, 0, 10, 8, 2, 0, 0, 0],
    ));
    bad_iend.extend_from_slice(&png_chunk(b"IEND", b"hidden"));
    assert!(inspect_bytes(&bad_iend).is_err());

    // 4. Stale provenance lockfile (dead PID and empty orphan) must be reclaimed automatically
    let master = dir.join("kv_v1.psd");
    fs::write(
        &master,
        build_synthetic_psd(3840, 2160, 3, 3, Some(350), false),
    )
    .unwrap();
    let prov_path = dir.join("prov_stale.json");
    let lock_path = dir.join("prov_stale.json.lock");

    // Dead PID lock
    fs::write(&lock_path, "pid=999999999\n").unwrap();
    record_provenance(&ProvenanceInput {
        project: &project,
        tag: "v1-dead-pid",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:02:00+09:00"),
        out_path: &prov_path,
    })
    .unwrap();

    // Empty orphan lock
    fs::write(&lock_path, "").unwrap();
    record_provenance(&ProvenanceInput {
        project: &project,
        tag: "v2-empty-lock",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:03:00+09:00"),
        out_path: &prov_path,
    })
    .unwrap();
    let content = fs::read_to_string(&prov_path).unwrap();
    assert!(content.contains("\"v1-dead-pid\""));
    assert!(content.contains("\"v2-empty-lock\""));

    // 5. Deeply nested JSON in provenance.json must be rejected
    let deep_path = dir.join("deep.json");
    fs::write(&deep_path, format!("{}{}", "[".repeat(32), "]".repeat(32))).unwrap();
    assert!(record_provenance(&ProvenanceInput {
        project: &project,
        tag: "deep",
        master_path: &master,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T01:04:00+09:00"),
        out_path: &deep_path,
    })
    .is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn regression_os_lock_psd_units_and_boundaries() {
    let dir = temp_dir("os_lock_and_bounds");
    let project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let rights = parse_rights(include_str!("../templates/rights.okf.yaml")).unwrap();
    let whitelist =
        parse_whitelist(include_str!("../templates/assets-whitelist.okf.yaml")).unwrap();

    // 1. Exact DPI boundary: 349 fails when min_dpi=350, 350 passes
    let png_349 = dir.join("clienta_kv_349.png");
    fs::write(
        &png_349,
        build_synthetic_png(3840, 2160, 2, Some(349), None, false, None),
    )
    .unwrap();
    let rep_349 =
        run_preflight_checks(&project, &png_349, None, Some(&rights), Some(&whitelist)).unwrap();
    assert!(!rep_349.passed);
    assert!(rep_349.items.iter().any(|i| i.name == "dpi" && !i.passed));

    // 2. Malformed rights with nda_private visibility must still return Err (not Ok(allowed=false))
    let mut bad_rights = rights.clone();
    bad_rights.embargo_until = Some("not-a-timestamp".to_string());
    assert!(verify_embargo(
        &project,
        Some(&bad_rights),
        Some("2028-01-01T00:00:00+09:00")
    )
    .is_err());

    // 3. PSD px/cm unit=2 (100 px/cm -> 254 DPI) and malformed 8BIM rejection
    let mut psd_cm = build_synthetic_psd(100, 100, 3, 3, None, false);
    // Replace empty Image Resources (last 4 bytes) with 0x03ED unit=2 (100 px/cm)
    let len = psd_cm.len();
    psd_cm.truncate(len - 4);
    let mut res = Vec::new();
    res.extend_from_slice(b"8BIM");
    res.extend_from_slice(&0x03EDu16.to_be_bytes());
    res.extend_from_slice(&[0, 0]);
    let mut info = Vec::new();
    info.extend_from_slice(&(100u32 << 16).to_be_bytes());
    info.extend_from_slice(&2u16.to_be_bytes()); // px/cm
    info.extend_from_slice(&1u16.to_be_bytes());
    info.extend_from_slice(&(100u32 << 16).to_be_bytes());
    info.extend_from_slice(&2u16.to_be_bytes());
    info.extend_from_slice(&1u16.to_be_bytes());
    res.extend_from_slice(&(info.len() as u32).to_be_bytes());
    res.extend_from_slice(&info);
    psd_cm.extend_from_slice(&(res.len() as u32).to_be_bytes());
    psd_cm.extend_from_slice(&res);
    let cm_info = inspect_bytes(&psd_cm).unwrap();
    assert_eq!(cm_info.dpi, Some(254));

    let mut bad_8bim = build_synthetic_psd(100, 100, 3, 3, None, false);
    let blen = bad_8bim.len();
    bad_8bim.truncate(blen - 4);
    bad_8bim.extend_from_slice(&4u32.to_be_bytes());
    bad_8bim.extend_from_slice(b"NOPE");
    assert!(inspect_bytes(&bad_8bim).is_err());

    // 4. OS advisory lock: live holder blocks writer until released, never preempted or deleted
    let master = dir.join("kv_v1.psd");
    fs::write(
        &master,
        build_synthetic_psd(3840, 2160, 3, 3, Some(350), false),
    )
    .unwrap();
    let prov_path = dir.join("prov_live_lock.json");
    let lock_path = dir.join("prov_live_lock.json.lock");
    let held_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    held_lock.lock().unwrap();

    let proj_c = project.clone();
    let master_c = master.clone();
    let prov_c = prov_path.clone();
    let writer = thread::spawn(move || {
        record_provenance(&ProvenanceInput {
            project: &proj_c,
            tag: "after-unlock",
            master_path: &master_c,
            timelapse_path: None,
            tool_label: None,
            recorded_at_override: Some("2026-12-30T01:05:00+09:00"),
            out_path: &prov_c,
        })
        .unwrap();
    });

    // While lock is held, writer must not have written yet
    thread::sleep(std::time::Duration::from_millis(80));
    assert!(!prov_path.exists());
    drop(held_lock);
    writer.join().unwrap();
    assert!(fs::read_to_string(&prov_path)
        .unwrap()
        .contains("\"after-unlock\""));

    // 5. Provenance symlinked parent dir rejected
    #[cfg(unix)]
    {
        let real_sub = dir.join("real_sub");
        fs::create_dir_all(&real_sub).unwrap();
        let sym_sub = dir.join("sym_sub");
        std::os::unix::fs::symlink(&real_sub, &sym_sub).unwrap();
        assert!(record_provenance(&ProvenanceInput {
            project: &project,
            tag: "bad-parent",
            master_path: &master,
            timelapse_path: None,
            tool_label: None,
            recorded_at_override: Some("2026-12-30T01:06:00+09:00"),
            out_path: &sym_sub.join("prov.json"),
        })
        .is_err());
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn regression_psd_strict_structure_and_lock_hardening() {
    let dir = temp_dir("psd-strict-lock");

    // 1. Header-only 26-byte PSD and color-mode-only 30-byte PSD must be rejected.
    let mut header_only_psd = Vec::new();
    header_only_psd.extend_from_slice(b"8BPS");
    header_only_psd.extend_from_slice(&1u16.to_be_bytes());
    header_only_psd.extend_from_slice(&[0u8; 6]);
    header_only_psd.extend_from_slice(&4u16.to_be_bytes());
    header_only_psd.extend_from_slice(&100u32.to_be_bytes());
    header_only_psd.extend_from_slice(&100u32.to_be_bytes());
    header_only_psd.extend_from_slice(&8u16.to_be_bytes());
    header_only_psd.extend_from_slice(&3u16.to_be_bytes());
    let header_only_path = dir.join("header_only.psd");
    fs::write(&header_only_path, &header_only_psd).unwrap();
    assert!(inspect_file(&header_only_path).is_err());

    let mut no_res_len_psd = header_only_psd.clone();
    no_res_len_psd.extend_from_slice(&0u32.to_be_bytes()); // color mode len = 0, missing image-resources len
    let no_res_len_path = dir.join("no_res_len.psd");
    fs::write(&no_res_len_path, &no_res_len_psd).unwrap();
    assert!(inspect_file(&no_res_len_path).is_err());

    // 2. 0x03ED ResolutionInfo shorter than 16 bytes (e.g. 8 bytes) must be rejected.
    let mut short_resinfo_psd = no_res_len_psd.clone();
    let mut res = Vec::new();
    res.extend_from_slice(b"8BIM");
    res.extend_from_slice(&0x03EDu16.to_be_bytes());
    res.extend_from_slice(&0u16.to_be_bytes());
    res.extend_from_slice(&8u32.to_be_bytes());
    res.extend_from_slice(&(300u32 << 16).to_be_bytes());
    res.extend_from_slice(&1u16.to_be_bytes());
    res.extend_from_slice(&1u16.to_be_bytes());
    short_resinfo_psd.extend_from_slice(&(res.len() as u32).to_be_bytes());
    short_resinfo_psd.extend_from_slice(&res);
    let short_resinfo_path = dir.join("short_03ed.psd");
    fs::write(&short_resinfo_path, &short_resinfo_psd).unwrap();
    assert!(inspect_file(&short_resinfo_path).is_err());

    // 2b. Overlong (>16 bytes) 0x03ED ResolutionInfo must also be rejected.
    let mut long_resinfo_psd = no_res_len_psd.clone();
    let mut long_res = Vec::new();
    long_res.extend_from_slice(b"8BIM");
    long_res.extend_from_slice(&0x03EDu16.to_be_bytes());
    long_res.extend_from_slice(&0u16.to_be_bytes());
    long_res.extend_from_slice(&20u32.to_be_bytes());
    long_res.extend_from_slice(&[0u8; 20]);
    long_resinfo_psd.extend_from_slice(&(long_res.len() as u32).to_be_bytes());
    long_resinfo_psd.extend_from_slice(&long_res);
    let long_resinfo_path = dir.join("long_03ed.psd");
    fs::write(&long_resinfo_path, &long_resinfo_psd).unwrap();
    assert!(inspect_file(&long_resinfo_path).is_err());

    // 3. Symlinked .lock path must be rejected (O_NOFOLLOW + symlink guard).
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let master = dir.join("master.png");
        fs::write(
            &master,
            build_synthetic_png(64, 64, 6, Some(300), None, false, None),
        )
        .unwrap();
        let real_target = dir.join("real_target.txt");
        fs::write(&real_target, b"untouched").unwrap();
        let out_json = dir.join("prov.json");
        let lock_symlink = dir.join("prov.json.lock");
        symlink(&real_target, &lock_symlink).unwrap();

        let project = parse_project(
            r#"
type: Project
project_id: "proj-lock-sym"
title: "Lock Symlink Test"
client: "Client"
status: "wip"
visibility: "private"
embargo_until: "none"
"#,
        )
        .unwrap();
        let err = record_provenance(&ProvenanceInput {
            project: &project,
            tag: "rough",
            master_path: &master,
            timelapse_path: None,
            tool_label: None,
            recorded_at_override: Some("2026-12-30T02:30:00+09:00"),
            out_path: &out_json,
        })
        .unwrap_err();
        assert!(err.contains("symlink"));
        assert_eq!(fs::read(&real_target).unwrap(), b"untouched");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn init_creates_three_layer_project_and_passes_okf_loaders() {
    use creator_preflight::init::{init_project, InitInput};
    use creator_preflight::okf::{load_project, load_rights, load_whitelist};

    let root = temp_dir("init-project");
    let proj_dir = root.join("client-a-kv");

    let report = init_project(&InitInput {
        target_dir: &proj_dir,
        project_id: "2026-099-client-a",
        title: "Client A \"KV\" Project",
        client: "Client A",
        visibility: "nda_private",
        embargo_until: "2027-06-01T00:00:00+09:00",
        generated_at_override: Some("2026-12-30T13:00:00+09:00"),
    })
    .unwrap();
    assert_eq!(report.created_dirs.len(), 6);
    assert_eq!(report.created_files.len(), 9);

    for d in ["masters", "work", "dist", "public", "meta", "scripts"] {
        assert!(proj_dir.join(d).is_dir());
    }
    assert!(proj_dir.join(".gitattributes").is_file());
    assert!(proj_dir.join(".gitignore").is_file());
    assert!(proj_dir.join("scripts/check-delivery.sh").is_file());
    assert!(proj_dir.join("scripts/check-delivery.ps1").is_file());

    let project = load_project(&proj_dir.join("meta/project.okf.yaml")).unwrap();
    let rights = load_rights(&proj_dir.join("meta/rights.okf.yaml")).unwrap();
    let whitelist = load_whitelist(&proj_dir.join("meta/assets-whitelist.okf.yaml")).unwrap();
    assert_eq!(project.project_id, "2026-099-client-a");
    assert_eq!(rights.project_id, "2026-099-client-a");
    assert_eq!(whitelist.assets.len(), 1);
    assert_eq!(project.title, "Client A \"KV\" Project");
    assert_eq!(project.client, "Client A");
    let checklist = fs::read_to_string(proj_dir.join("meta/contract-checklist.md")).unwrap();
    assert!(checklist.contains("2026-12-30T13:00:00+09:00"));
    assert!(checklist.contains("`meta/project.okf.yaml`"));

    // nda_private project must fail closed in embargo gate.
    let verdict =
        verify_embargo(&project, Some(&rights), Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!verdict.allowed);

    // Re-running init on the same dir must refuse to overwrite existing files.
    let err = init_project(&InitInput {
        target_dir: &proj_dir,
        project_id: "2026-099-client-a",
        title: "Again",
        client: "Client A",
        visibility: "nda_private",
        embargo_until: "tbd",
        generated_at_override: Some("2026-12-30T13:00:00+09:00"),
    })
    .unwrap_err();
    assert!(err.contains("refusing to overwrite"));

    // Invalid visibility and control chars must be rejected.
    let bad_vis = init_project(&InitInput {
        target_dir: &root.join("bad-vis"),
        project_id: "p1",
        title: "T",
        client: "C",
        visibility: "internal",
        embargo_until: "none",
        generated_at_override: None,
    });
    assert!(bad_vis.is_err());

    let bad_ctrl = init_project(&InitInput {
        target_dir: &root.join("bad-ctrl"),
        project_id: "p1\nevil: true",
        title: "T",
        client: "C",
        visibility: "nda_private",
        embargo_until: "none",
        generated_at_override: None,
    });
    assert!(bad_ctrl.is_err());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_lock_identity_guard_against_master_and_timelapse() {
    let dir = temp_dir("lock-identity");
    let out_json = dir.join("prov.json");
    let lock_path = dir.join("prov.json.lock");
    fs::write(&lock_path, b"master-bytes").unwrap();
    let other_master = dir.join("other.png");
    fs::write(
        &other_master,
        build_synthetic_png(16, 16, 6, Some(300), None, false, None),
    )
    .unwrap();

    let project = parse_project(
        r#"
type: Project
project_id: "proj-lock-id"
title: "Lock Identity Test"
client: "Client"
status: "wip"
visibility: "private"
embargo_until: "none"
"#,
    )
    .unwrap();

    // Case 1: --master points to <out>.lock.
    let err_master = record_provenance(&ProvenanceInput {
        project: &project,
        tag: "rough",
        master_path: &lock_path,
        timelapse_path: None,
        tool_label: None,
        recorded_at_override: Some("2026-12-30T13:00:00+09:00"),
        out_path: &out_json,
    })
    .unwrap_err();
    assert!(err_master.contains("same file as --master"));

    // Case 2: --timelapse points to <out>.lock.
    let err_tl = record_provenance(&ProvenanceInput {
        project: &project,
        tag: "rough",
        master_path: &other_master,
        timelapse_path: Some(&lock_path),
        tool_label: None,
        recorded_at_override: Some("2026-12-30T13:00:00+09:00"),
        out_path: &out_json,
    })
    .unwrap_err();
    assert!(err_tl.contains("same file as --timelapse"));

    assert_eq!(fs::read(&lock_path).unwrap(), b"master-bytes");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn regression_init_review_fixes_roundtrip_symlink_public_ctrl_and_wrapper() {
    use creator_preflight::init::{init_project, InitInput};
    use creator_preflight::okf::{load_project, load_rights};

    let root = temp_dir("init-fixes");

    // 1. Escaped quote + hash comment round-trip.
    let hash_dir = root.join("hash-title");
    init_project(&InitInput {
        target_dir: &hash_dir,
        project_id: "2026-hash",
        title: "a\" # b",
        client: "c\\d",
        visibility: "public",
        embargo_until: "none",
        generated_at_override: Some("2026-12-30T13:45:00+09:00"),
    })
    .unwrap();
    let project = load_project(&hash_dir.join("meta/project.okf.yaml")).unwrap();
    let rights = load_rights(&hash_dir.join("meta/rights.okf.yaml")).unwrap();
    assert_eq!(project.title, "a\" # b");
    assert_eq!(project.client, "c\\d");

    // 2. --visibility public --embargo-until none must be allowed by generated rights.
    let verdict =
        verify_embargo(&project, Some(&rights), Some("2026-12-30T13:46:00+09:00")).unwrap();
    assert!(
        verdict.allowed,
        "expected public/none project to be allowed"
    );

    // 3. Control characters in --embargo-until and --generated-at must be rejected.
    assert!(init_project(&InitInput {
        target_dir: &root.join("ctrl-emb"),
        project_id: "p-ctrl-1",
        title: "T",
        client: "C",
        visibility: "nda_private",
        embargo_until: "\n2027-03-01T00:00:00+09:00",
        generated_at_override: None,
    })
    .is_err());
    assert!(init_project(&InitInput {
        target_dir: &root.join("ctrl-gen"),
        project_id: "p-ctrl-2",
        title: "T",
        client: "C",
        visibility: "nda_private",
        embargo_until: "none",
        generated_at_override: Some("2026-12-30T13:45:00+09:00\n"),
    })
    .is_err());

    // 4. Symlink target with trailing slash and child under symlink must both fail closed.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let real_dir = root.join("real");
        fs::create_dir_all(&real_dir).unwrap();
        let sym_dir = root.join("sym");
        symlink(&real_dir, &sym_dir).unwrap();

        let err_slash = init_project(&InitInput {
            target_dir: std::path::Path::new(&format!("{}/", sym_dir.display())),
            project_id: "p-sym-slash",
            title: "T",
            client: "C",
            visibility: "nda_private",
            embargo_until: "none",
            generated_at_override: None,
        })
        .unwrap_err();
        assert!(err_slash.contains("symlink"));

        let err_child = init_project(&InitInput {
            target_dir: &sym_dir.join("child"),
            project_id: "p-sym-child",
            title: "T",
            client: "C",
            visibility: "nda_private",
            embargo_until: "none",
            generated_at_override: None,
        })
        .unwrap_err();
        assert!(err_child.contains("symlink"));
        assert!(!real_dir.join("meta").exists());
        assert!(!real_dir.join("child").exists());

        let dotdot_sym = root.join("missing").join("..").join("sym").join("child");
        let err_dotdot = init_project(&InitInput {
            target_dir: &dotdot_sym,
            project_id: "p-sym-dotdot",
            title: "T",
            client: "C",
            visibility: "nda_private",
            embargo_until: "none",
            generated_at_override: None,
        })
        .unwrap_err();
        assert!(err_dotdot.contains(".."));
        assert!(!real_dir.join("child").exists());
    }

    // 5. Desktop wrapper check-delivery.sh must check ALL args and fail if 2nd file fails.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin_dir = root.join("stub-bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let stub = bin_dir.join("creator-preflight");
        fs::write(
            &stub,
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in *bad.png) exit 1;; esac; done\nexit 0\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&stub).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&stub, perms).unwrap();

        let ok_file = root.join("ok.png");
        let bad_file = root.join("bad.png");
        fs::write(&ok_file, b"ok").unwrap();
        fs::write(&bad_file, b"bad").unwrap();

        let orig_path = std::env::var("PATH").unwrap_or_default();
        let status = Command::new("sh")
            .arg(hash_dir.join("scripts/check-delivery.sh"))
            .arg(&ok_file)
            .arg(&bad_file)
            .env("PATH", format!("{}:{}", bin_dir.display(), orig_path))
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(1));
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_init_visibility_rights_and_enotdir() {
    use creator_preflight::init::{init_project, InitInput};
    use creator_preflight::okf::load_rights;

    let root = temp_dir("init-vis-enotdir");

    // 1. portfolio_only sets portfolio_allowed: true.
    let port_dir = root.join("portfolio-only");
    init_project(&InitInput {
        target_dir: &port_dir,
        project_id: "p-port",
        title: "Portfolio Work",
        client: "Client A",
        visibility: "portfolio_only",
        embargo_until: "none",
        generated_at_override: Some("2026-12-30T15:00:00+09:00"),
    })
    .unwrap();
    let port_rights = load_rights(&port_dir.join("meta/rights.okf.yaml")).unwrap();
    assert_eq!(port_rights.portfolio_allowed, Some(true));

    // 2. nda_private sets portfolio_allowed: false.
    let nda_dir = root.join("nda-private");
    init_project(&InitInput {
        target_dir: &nda_dir,
        project_id: "p-nda",
        title: "NDA Work",
        client: "Client B",
        visibility: "nda_private",
        embargo_until: "none",
        generated_at_override: Some("2026-12-30T15:00:00+09:00"),
    })
    .unwrap();
    let nda_rights = load_rights(&nda_dir.join("meta/rights.okf.yaml")).unwrap();
    assert_eq!(nda_rights.portfolio_allowed, Some(false));

    // 3. Non-NotFound symlink_metadata error arm (ENOTDIR on Unix when an ancestor is a regular file).
    #[cfg(unix)]
    {
        let blocker = root.join("regular-file");
        fs::write(&blocker, b"data").unwrap();
        let err = init_project(&InitInput {
            target_dir: &blocker.join("child"),
            project_id: "p-enotdir",
            title: "T",
            client: "C",
            visibility: "nda_private",
            embargo_until: "none",
            generated_at_override: None,
        })
        .unwrap_err();
        assert!(
            err.contains("failed to inspect path component"),
            "unexpected error: {err}"
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn export_public_json_reports_digests_and_counts() {
    let dir = temp_dir("export_json");
    let template = include_str!("../templates/project.okf.yaml");
    let proj = dir.join("project.okf.yaml");
    let proj_yaml = template
        .replace("visibility: \"nda_private\"", "visibility: \"public\"")
        .replace(
            "embargo_until: \"2027-03-01T00:00:00+09:00\"",
            "embargo_until: \"none\"",
        );
    assert_ne!(proj_yaml, template, "template replacements must apply");
    fs::write(&proj, &proj_yaml).unwrap();

    let in_dir = dir.join("dist");
    fs::create_dir_all(&in_dir).unwrap();
    let in_file = in_dir.join("src.png");
    let png = build_synthetic_png(64, 64, 6, Some(72), Some(b"Author\0Secret"), true, None);
    fs::write(&in_file, &png).unwrap();
    let out_dir = dir.join("public");

    let out = Command::new(env!("CARGO_BIN_EXE_creator-preflight"))
        .args([
            "export-public",
            proj.to_str().unwrap(),
            "--input",
            in_file.to_str().unwrap(),
            "--out-dir",
            out_dir.to_str().unwrap(),
            "--now",
            "2027-04-01T00:00:00+09:00",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stderr.is_empty(), "expected empty stderr on success");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let in_hex = creator_preflight::sha256::sha256_bytes_hex(&png);
    let out_bytes = fs::read(out_dir.join("src.png")).unwrap();
    let out_hex = creator_preflight::sha256::sha256_bytes_hex(&out_bytes);
    assert!(stdout.contains("\"status\": \"ok\""), "stdout: {stdout}");
    assert!(stdout.contains("\"format\": \"png\""), "stdout: {stdout}");
    assert!(stdout.contains("\"width\": 64"), "stdout: {stdout}");
    assert!(stdout.contains("\"height\": 64"), "stdout: {stdout}");
    assert!(
        stdout.contains(&format!("\"input_bytes\": {}", png.len())),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(&format!("\"output_bytes\": {}", out_bytes.len())),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "\"bytes_saved\": {}",
            png.len().saturating_sub(out_bytes.len())
        )),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("\"removed_chunks\": 2"),
        "expected tEXt + tIME stripped, stdout: {stdout}"
    );
    assert!(stdout.contains(&format!("\"input_sha256\": \"{in_hex}\"")));
    assert!(stdout.contains(&format!("\"output_sha256\": \"{out_hex}\"")));
    assert_ne!(in_hex, out_hex);

    // export-public error contract: exit 1/2, empty stdout, plain text stderr (unlike check/verify-embargo exit 1).
    let priv_proj = dir.join("private.okf.yaml");
    fs::write(&priv_proj, template).unwrap();
    let err_out = Command::new(env!("CARGO_BIN_EXE_creator-preflight"))
        .args([
            "export-public",
            priv_proj.to_str().unwrap(),
            "--input",
            in_file.to_str().unwrap(),
            "--out-dir",
            dir.join("public_denied").to_str().unwrap(),
            "--now",
            "2026-12-30T00:00:00+09:00",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(err_out.status.code(), Some(1));
    assert!(err_out.stdout.is_empty(), "expected empty stdout on error");
    assert!(String::from_utf8_lossy(&err_out.stderr).contains("error:"));

    // Missing input also follows stderr plain-text error contract with --json.
    let missing_out = Command::new(env!("CARGO_BIN_EXE_creator-preflight"))
        .args([
            "export-public",
            proj.to_str().unwrap(),
            "--input",
            dir.join("missing.png").to_str().unwrap(),
            "--out-dir",
            dir.join("public_missing").to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(missing_out.status.code(), Some(2));
    assert!(
        missing_out.stdout.is_empty(),
        "expected empty stdout on missing input"
    );
    assert!(String::from_utf8_lossy(&missing_out.stderr).contains("error:"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn init_cli_rejects_empty_and_whitespace_target_dir() {
    for raw in ["", "   "] {
        let out = Command::new(env!("CARGO_BIN_EXE_creator-preflight"))
            .args([
                "init",
                raw,
                "--project-id",
                "p1",
                "--title",
                "Title",
                "--client",
                "Client",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "raw={raw:?}");
        assert!(
            out.stdout.is_empty(),
            "expected empty stdout for raw={raw:?}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("error: target directory must not be empty"),
            "unexpected stderr for raw={raw:?}: {stderr}"
        );
    }
}
