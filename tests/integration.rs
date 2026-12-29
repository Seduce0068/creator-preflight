use creator_preflight::checks::run_preflight_checks;
use creator_preflight::embargo::verify_embargo;
use creator_preflight::export::export_public;
use creator_preflight::image_inspect::inspect_file;
use creator_preflight::okf::{parse_project, parse_rights, parse_whitelist};
use creator_preflight::provenance::{record_provenance, ProvenanceInput};
use creator_preflight::sha256::sha256_file_hex;
use std::fs;
use std::path::PathBuf;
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
    // Minimal dummy CRC (inspector does not require CRC recomputation for unit fixtures)
    out.extend_from_slice(&[0u8; 4]);
    out
}

fn build_synthetic_png(
    width: u32,
    height: u32,
    color_type: u8,
    dpi: Option<u32>,
    text_chunk: Option<&[u8]>,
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

    data.extend_from_slice(&png_chunk(b"IEND", &[]));
    data
}

fn build_synthetic_jpeg(width: u16, height: u16, dpi: u16, with_exif: bool) -> Vec<u8> {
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

    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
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
        build_synthetic_png(3840, 2160, 2, Some(350), None),
    )
    .unwrap();

    let report =
        run_preflight_checks(&project, &good_png, None, Some(&rights), Some(&whitelist)).unwrap();
    assert!(report.passed, "expected pass, got: {:?}", report.items);

    // Failing PNG (wrong dimensions + sensitive tEXt metadata + unregistered asset)
    let bad_png = dir.join("wrong_name.png");
    fs::write(
        &bad_png,
        build_synthetic_png(1920, 1080, 2, Some(72), Some(b"Author\0/home/alice/wip")),
    )
    .unwrap();
    let mut bad_rights = rights.clone();
    bad_rights
        .third_party_assets
        .push("unregistered-font".to_string());

    let bad_report = run_preflight_checks(
        &project,
        &bad_png,
        None,
        Some(&bad_rights),
        Some(&whitelist),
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

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn embargo_gate_enforces_visibility_and_timestamp() {
    let mut project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    // Default template is nda_private
    let v1 = verify_embargo(&project, Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v1.allowed);

    // Switch to public, before embargo
    project.visibility = "public".to_string();
    let v2 = verify_embargo(&project, Some("2027-02-28T23:59:59+09:00")).unwrap();
    assert!(!v2.allowed);

    // Exact embargo lift timestamp
    let v3 = verify_embargo(&project, Some("2027-03-01T00:00:00+09:00")).unwrap();
    assert!(v3.allowed);

    // tbd must fail-closed
    project.embargo_until = Some("tbd".to_string());
    let v4 = verify_embargo(&project, Some("2028-01-01T00:00:00+09:00")).unwrap();
    assert!(!v4.allowed);
}

#[test]
fn provenance_records_milestones_without_mutating_master() {
    let dir = temp_dir("provenance");
    let project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();
    let master = dir.join("kv_v1.psd");
    fs::write(&master, build_synthetic_psd(3840, 2160, 4, 4)).unwrap();
    let before_sha = sha256_file_hex(&master).unwrap();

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
        build_synthetic_png(3840, 2160, 6, Some(350), Some(b"Comment\0/home/user/wip")),
    )
    .unwrap();
    let input_sha = sha256_file_hex(&input_png).unwrap();

    let mut project = parse_project(include_str!("../templates/project.okf.yaml")).unwrap();

    // 1. Denied while nda_private
    let denied = export_public(
        &project,
        &input_png,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(denied.err().unwrap().0, 1);

    // 2. Copy-on-Write violation if out_dir == masters_dir
    project.visibility = "public".to_string();
    let cow = export_public(
        &project,
        &input_png,
        &masters_dir,
        Some("2028-01-01T00:00:00+09:00"),
    );
    assert_eq!(cow.err().unwrap().0, 2);

    // 3. Allowed after embargo -> metadata stripped, master untouched
    let ok = export_public(
        &project,
        &input_png,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(ok.removed_chunks, 1);
    assert_eq!(sha256_file_hex(&input_png).unwrap(), input_sha);

    let exported_info = inspect_file(&ok.output_path).unwrap();
    assert!(exported_info.metadata_findings.is_empty());
    assert_eq!(exported_info.width_px, 3840);
    assert!(exported_info.has_alpha);

    // 4. JPEG EXIF strip check
    let input_jpg = masters_dir.join("preview.jpg");
    fs::write(&input_jpg, build_synthetic_jpeg(1600, 900, 300, true)).unwrap();
    let jpg_before = inspect_file(&input_jpg).unwrap();
    assert!(!jpg_before.metadata_findings.is_empty());

    let jpg_ok = export_public(
        &project,
        &input_jpg,
        &public_dir,
        Some("2028-01-01T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(jpg_ok.removed_chunks, 1);
    let jpg_after = inspect_file(&jpg_ok.output_path).unwrap();
    assert!(jpg_after.metadata_findings.is_empty());
    assert_eq!(jpg_after.dpi, Some(300));

    let _ = fs::remove_dir_all(&dir);
}
