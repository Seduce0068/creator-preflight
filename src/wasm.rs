//! Zero-dependency in-memory inspection and metadata-stripping API and `wasm32-unknown-unknown` C-ABI exports.
//!
//! Enables iPadOS / iOS Safari (and any browser) to inspect and strip PNG / JPEG metadata
//! 100% locally in memory with zero server uploads (NDA-safe).
//!
//! Strip scope:
//! - PNG: strips `tEXt`, `iTXt`, `zTXt`, `eXIf`, `tIME`, and trailing bytes after `IEND`.
//!   `iCCP` color profile chunks are intentionally preserved to avoid altering artwork colors.
//! - JPEG: strips `APP1..=APP15` (including Exif/XMP/ICC `APP2`), `COM`, non-JFIF `APP0`,
//!   embedded JFIF thumbnails, and trailing bytes after `EOI`.
//! - PSD: rejected (convert to PNG or JPEG before public export/stripping).
//!
//! Scope note: this API inspects image headers, CRC/structure, and embedded metadata, and
//! strips metadata chunks/segments from PNG/JPEG bytes only. It does not evaluate project
//! `rights.okf.yaml`, embargo windows, or `deliverables` specs; the C-ABI return codes are
//! `0` (OK) and `1` (error), distinct from the CLI `0`/`1`/`2`.

use crate::checks::json_escape;
use crate::export::strip_metadata_bytes;
use crate::image_inspect::inspect_bytes;
use crate::sha256::sha256_bytes_hex;

/// Inspect raw image bytes and return a JSON summary string.
pub fn inspect_bytes_json(data: &[u8]) -> String {
    match inspect_bytes(data) {
        Ok(info) => {
            let dpi = match info.dpi {
                Some(v) => v.to_string(),
                None => "null".to_string(),
            };
            let findings = info
                .metadata_findings
                .iter()
                .map(|f| format!("\"{}\"", json_escape(f)))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "{{\"status\":\"ok\",\"format\":\"{}\",\"width_px\":{},\"height_px\":{},\"dpi\":{},\"color_mode\":\"{}\",\"has_alpha\":{},\"size_bytes\":{},\"metadata_findings\":[{}]}}",
                info.format.as_str(),
                info.width_px,
                info.height_px,
                dpi,
                json_escape(&info.color_mode),
                info.has_alpha,
                info.size_bytes,
                findings
            )
        }
        Err(err) => format!(
            "{{\"status\":\"error\",\"error\":\"{}\"}}",
            json_escape(&err)
        ),
    }
}

/// Strip embedded metadata from PNG/JPEG bytes in memory and return a JSON report plus cleaned bytes.
///
/// Rejects raw PSD bytes and malformed inputs with `("{\"status\":\"error\",...}", None)`.
pub fn strip_metadata_bytes_json(data: &[u8]) -> (String, Option<Vec<u8>>) {
    match strip_metadata_bytes(data) {
        Ok(stripped) => {
            let input_bytes = data.len();
            let output_bytes = stripped.bytes.len();
            let bytes_saved = input_bytes.saturating_sub(output_bytes);
            let input_sha256 = sha256_bytes_hex(data);
            let output_sha256 = sha256_bytes_hex(&stripped.bytes);
            let json = format!(
                "{{\"status\":\"ok\",\"format\":\"{}\",\"width_px\":{},\"height_px\":{},\"input_bytes\":{},\"output_bytes\":{},\"bytes_saved\":{},\"removed_chunks\":{},\"input_sha256\":\"{}\",\"output_sha256\":\"{}\"}}",
                stripped.info.format.as_str(),
                stripped.info.width_px,
                stripped.info.height_px,
                input_bytes,
                output_bytes,
                bytes_saved,
                stripped.removed_chunks,
                input_sha256,
                output_sha256
            );
            (json, Some(stripped.bytes))
        }
        Err(err) => (
            format!(
                "{{\"status\":\"error\",\"error\":\"{}\"}}",
                json_escape(&err)
            ),
            None,
        ),
    }
}

#[cfg(target_arch = "wasm32")]
mod ffi {
    use super::{inspect_bytes_json, strip_metadata_bytes_json};
    use std::alloc::{alloc, dealloc, Layout};
    use std::cell::RefCell;

    thread_local! {
        static LAST_RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static LAST_OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    fn set_error(msg: &'static [u8]) -> i32 {
        LAST_RESULT.with(|r| {
            *r.borrow_mut() = msg.to_vec();
        });
        LAST_OUTPUT.with(|o| o.borrow_mut().clear());
        1
    }

    /// Allocate `len` bytes with 1-byte alignment in Wasm linear memory.
    ///
    /// Returns null if `len == 0`, exceeds `isize::MAX`, or allocation fails.
    /// Callers must free each non-null pointer exactly once with `cpf_dealloc(ptr, len)`.
    #[no_mangle]
    pub extern "C" fn cpf_alloc(len: usize) -> *mut u8 {
        if len == 0 || len > isize::MAX as usize {
            return std::ptr::null_mut();
        }
        let Ok(layout) = Layout::from_size_align(len, 1) else {
            return std::ptr::null_mut();
        };
        // SAFETY: `layout` has non-zero size (`len > 0`) and alignment `1`.
        unsafe { alloc(layout) }
    }

    /// Deallocate a buffer returned by `cpf_alloc(len)`.
    ///
    /// # Safety
    /// `ptr` must have been returned by `cpf_alloc(len)` with the exact same `len`
    /// and must not have been deallocated already.
    #[no_mangle]
    pub unsafe extern "C" fn cpf_dealloc(ptr: *mut u8, len: usize) {
        if ptr.is_null() || len == 0 || len > isize::MAX as usize {
            return;
        }
        if let Ok(layout) = Layout::from_size_align(len, 1) {
            // SAFETY: caller guarantees `ptr` was allocated with this exact `layout` and freed once.
            dealloc(ptr, layout);
        }
    }

    /// Inspect `len` bytes starting at `ptr` and store the UTF-8 JSON report in `LAST_RESULT`.
    ///
    /// Always clears `LAST_OUTPUT` so cleaned bytes from a previous `cpf_strip_bytes` call can
    /// never be read back as stale output after an inspection call. Returns `0` when the image
    /// parses cleanly, or `1` on inspection error.
    ///
    /// # Safety
    /// If `len > 0`, `ptr` must be valid for reads of `len` bytes.
    #[no_mangle]
    pub unsafe extern "C" fn cpf_inspect_bytes(ptr: *const u8, len: usize) -> i32 {
        LAST_OUTPUT.with(|o| o.borrow_mut().clear());
        let slice = if len == 0 {
            &[]
        } else if len > isize::MAX as usize {
            return set_error(
                b"{\"status\":\"error\",\"error\":\"input length exceeds isize::MAX\"}",
            );
        } else if ptr.is_null() {
            return set_error(b"{\"status\":\"error\",\"error\":\"null input pointer\"}");
        } else {
            // SAFETY: caller guarantees `ptr` is non-null and valid for `len` bytes (`<= isize::MAX`).
            std::slice::from_raw_parts(ptr, len)
        };
        let json = inspect_bytes_json(slice);
        let code = if json.starts_with("{\"status\":\"ok\"") {
            0
        } else {
            1
        };
        LAST_RESULT.with(|r| {
            *r.borrow_mut() = json.into_bytes();
        });
        code
    }

    /// Strip metadata from `len` PNG/JPEG bytes starting at `ptr`.
    ///
    /// Stores the UTF-8 JSON verification report in `LAST_RESULT` and the cleaned image bytes in
    /// `LAST_OUTPUT` (cleared on error or null pointer so stale bytes cannot leak). Returns `0`
    /// on success or `1` on error (including PSD or malformed inputs).
    ///
    /// # Safety
    /// If `len > 0`, `ptr` must be valid for reads of `len` bytes.
    #[no_mangle]
    pub unsafe extern "C" fn cpf_strip_bytes(ptr: *const u8, len: usize) -> i32 {
        let slice = if len == 0 {
            &[]
        } else if len > isize::MAX as usize {
            return set_error(
                b"{\"status\":\"error\",\"error\":\"input length exceeds isize::MAX\"}",
            );
        } else if ptr.is_null() {
            return set_error(b"{\"status\":\"error\",\"error\":\"null input pointer\"}");
        } else {
            // SAFETY: caller guarantees `ptr` is non-null and valid for `len` bytes (`<= isize::MAX`).
            std::slice::from_raw_parts(ptr, len)
        };
        let (json, output) = strip_metadata_bytes_json(slice);
        let code = if output.is_some() { 0 } else { 1 };
        LAST_RESULT.with(|r| {
            *r.borrow_mut() = json.into_bytes();
        });
        LAST_OUTPUT.with(|o| {
            *o.borrow_mut() = output.unwrap_or_default();
        });
        code
    }

    /// Pointer to the UTF-8 JSON bytes from the most recent `cpf_inspect_bytes` or `cpf_strip_bytes` call.
    ///
    /// Contract:
    /// - Copy bytes before calling `cpf_inspect_bytes` or `cpf_strip_bytes` again.
    /// - Do **not** pass this pointer to `cpf_dealloc`.
    /// - When `cpf_result_len()` is `0`, this may return a non-null dangling pointer (`0x1`).
    #[no_mangle]
    pub extern "C" fn cpf_result_ptr() -> *const u8 {
        LAST_RESULT.with(|r| r.borrow().as_ptr())
    }

    /// Byte length of the UTF-8 JSON report from the most recent `cpf_inspect_bytes` or `cpf_strip_bytes` call.
    #[no_mangle]
    pub extern "C" fn cpf_result_len() -> usize {
        LAST_RESULT.with(|r| r.borrow().len())
    }

    /// Pointer to the cleaned PNG/JPEG bytes from the most recent successful `cpf_strip_bytes` call.
    ///
    /// Contract:
    /// - Copy bytes before calling `cpf_inspect_bytes` or `cpf_strip_bytes` again (both clear/replace the buffer).
    /// - Do **not** pass this pointer to `cpf_dealloc`.
    /// - When `cpf_output_len()` is `0`, this may return a non-null dangling pointer (`0x1`).
    #[no_mangle]
    pub extern "C" fn cpf_output_ptr() -> *const u8 {
        LAST_OUTPUT.with(|o| o.borrow().as_ptr())
    }

    /// Byte length of the cleaned PNG/JPEG bytes from the most recent successful `cpf_strip_bytes` call.
    #[no_mangle]
    pub extern "C" fn cpf_output_len() -> usize {
        LAST_OUTPUT.with(|o| o.borrow().len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_inspect::crc32_ieee;
    use crate::sha256::sha256_bytes_hex;

    fn png_chunk(chunk_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(payload);
        let mut crc_in = Vec::with_capacity(4 + payload.len());
        crc_in.extend_from_slice(chunk_type);
        crc_in.extend_from_slice(payload);
        out.extend_from_slice(&crc32_ieee(&crc_in).to_be_bytes());
        out
    }

    fn minimal_png(extra_chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&16u32.to_be_bytes());
        ihdr.extend_from_slice(&8u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        for (chunk_type, payload) in extra_chunks {
            png.extend_from_slice(&png_chunk(chunk_type, payload));
        }
        png.extend_from_slice(&png_chunk(b"IEND", &[]));
        png
    }

    fn minimal_jpeg_with_exif() -> Vec<u8> {
        let mut jpg = Vec::new();
        jpg.extend_from_slice(&[0xFF, 0xD8]); // SOI
                                              // APP1 Exif segment
        let exif = b"Exif\0\0GPS-SECRET";
        let app1_len = (2 + exif.len()) as u16;
        jpg.extend_from_slice(&[0xFF, 0xE1]);
        jpg.extend_from_slice(&app1_len.to_be_bytes());
        jpg.extend_from_slice(exif);
        // SOF0 32x24 3-component
        let sof0 = [8u8, 0, 24, 0, 32, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0];
        jpg.extend_from_slice(&[0xFF, 0xC0]);
        jpg.extend_from_slice(&((2 + sof0.len()) as u16).to_be_bytes());
        jpg.extend_from_slice(&sof0);
        // SOS + minimal entropy + EOI
        let sos = [1u8, 1, 0, 0, 63, 0];
        jpg.extend_from_slice(&[0xFF, 0xDA]);
        jpg.extend_from_slice(&((2 + sos.len()) as u16).to_be_bytes());
        jpg.extend_from_slice(&sos);
        jpg.extend_from_slice(&[0x00, 0xFF, 0xD9]);
        jpg
    }

    #[test]
    fn inspect_bytes_json_reports_valid_png_and_invalid_bytes() {
        let png = minimal_png(&[]);

        let ok = inspect_bytes_json(&png);
        assert!(ok.starts_with("{\"status\":\"ok\""), "got: {ok}");
        assert!(ok.contains("\"format\":\"png\""));
        assert!(ok.contains("\"width_px\":16"));
        assert!(ok.contains("\"height_px\":8"));

        let err = inspect_bytes_json(b"not-an-image");
        assert!(err.starts_with("{\"status\":\"error\""), "got: {err}");
    }

    #[test]
    fn inspect_bytes_json_rejects_crafted_png_chunk_len_overflow_without_panic() {
        let mut crafted = Vec::with_capacity(32);
        crafted.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        crafted.extend_from_slice(&0xFFFF_FFECu32.to_be_bytes());
        crafted.extend_from_slice(b"IHDR");
        crafted.extend_from_slice(&[0u8; 16]);

        let err = inspect_bytes_json(&crafted);
        assert!(err.starts_with("{\"status\":\"error\""), "got: {err}");
    }

    #[test]
    fn strip_metadata_bytes_json_strips_png_text_chunk_and_is_idempotent() {
        let png = minimal_png(&[(b"tEXt", b"Author\0secret-studio")]);
        let (json, output) = strip_metadata_bytes_json(&png);
        let cleaned = output.expect("expected cleaned PNG bytes");

        let expected_saved = png.len() - cleaned.len();
        let expected_in_sha = sha256_bytes_hex(&png);
        let expected_out_sha = sha256_bytes_hex(&cleaned);

        assert!(json.starts_with("{\"status\":\"ok\""), "got: {json}");
        assert!(json.contains("\"format\":\"png\""));
        assert!(json.contains("\"removed_chunks\":1"), "got: {json}");
        assert!(
            json.contains(&format!("\"bytes_saved\":{expected_saved}")),
            "got: {json}"
        );
        assert!(
            json.contains(&format!("\"input_sha256\":\"{expected_in_sha}\"")),
            "got: {json}"
        );
        assert!(
            json.contains(&format!("\"output_sha256\":\"{expected_out_sha}\"")),
            "got: {json}"
        );

        let reinspect = inspect_bytes_json(&cleaned);
        assert!(
            reinspect.contains("\"metadata_findings\":[]"),
            "got: {reinspect}"
        );

        let (second_json, second_output) = strip_metadata_bytes_json(&cleaned);
        let second_cleaned = second_output.expect("idempotent strip should succeed");
        assert!(
            second_json.contains("\"removed_chunks\":0"),
            "got: {second_json}"
        );
        assert!(
            second_json.contains("\"bytes_saved\":0"),
            "got: {second_json}"
        );
        assert_eq!(second_cleaned, cleaned);
    }

    #[test]
    fn strip_metadata_bytes_json_strips_jpeg_exif_segment() {
        let jpg = minimal_jpeg_with_exif();
        let (json, output) = strip_metadata_bytes_json(&jpg);
        let cleaned = output.expect("expected cleaned JPEG bytes");

        assert!(json.starts_with("{\"status\":\"ok\""), "got: {json}");
        assert!(json.contains("\"format\":\"jpeg\""));
        assert!(json.contains("\"width_px\":32"));
        assert!(json.contains("\"height_px\":24"));
        assert!(json.contains("\"removed_chunks\":1"), "got: {json}");
        assert!(
            json.contains(&format!("\"bytes_saved\":{}", jpg.len() - cleaned.len())),
            "got: {json}"
        );
        assert!(!cleaned.windows(10).any(|w| w == b"GPS-SECRET"));
    }

    #[test]
    fn strip_metadata_bytes_json_rejects_valid_psd_and_invalid_bytes() {
        // Minimal valid 34-byte PSD (26-byte header + 0 color mode data + 0 image resources)
        // so `inspect_psd` succeeds and `strip_metadata_bytes` hits the `ImageFormat::Psd` refusal arm.
        let mut psd = Vec::with_capacity(34);
        psd.extend_from_slice(b"8BPS");
        psd.extend_from_slice(&1u16.to_be_bytes()); // version
        psd.extend_from_slice(&[0u8; 6]); // reserved
        psd.extend_from_slice(&4u16.to_be_bytes()); // channels
        psd.extend_from_slice(&64u32.to_be_bytes()); // height
        psd.extend_from_slice(&64u32.to_be_bytes()); // width
        psd.extend_from_slice(&8u16.to_be_bytes()); // depth
        psd.extend_from_slice(&3u16.to_be_bytes()); // RGB mode
        psd.extend_from_slice(&0u32.to_be_bytes()); // color mode data length
        psd.extend_from_slice(&0u32.to_be_bytes()); // image resources length
        assert_eq!(psd.len(), 34);

        let (psd_json, psd_out) = strip_metadata_bytes_json(&psd);
        assert!(psd_out.is_none());
        assert!(psd_json.starts_with("{\"status\":\"error\""));
        assert!(
            psd_json.contains("refusing to export raw PSD"),
            "got: {psd_json}"
        );

        let (err_json, err_out) = strip_metadata_bytes_json(b"not-an-image");
        assert!(err_out.is_none());
        assert!(err_json.starts_with("{\"status\":\"error\""));
    }
}
