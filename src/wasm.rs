//! Zero-dependency in-memory inspection API and `wasm32-unknown-unknown` C-ABI exports.
//!
//! Enables iPadOS / iOS Safari (and any browser) to inspect PNG / JPEG / PSD bytes
//! 100% locally in memory with zero server uploads (NDA-safe).

use crate::checks::json_escape;
use crate::image_inspect::inspect_bytes;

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

#[cfg(target_arch = "wasm32")]
mod ffi {
    use super::inspect_bytes_json;
    use std::cell::RefCell;

    thread_local! {
        static LAST_RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    #[no_mangle]
    pub extern "C" fn cpf_alloc(len: usize) -> *mut u8 {
        if len == 0 {
            return std::ptr::null_mut();
        }
        let mut buf = Vec::<u8>::with_capacity(len);
        let ptr = buf.as_mut_ptr();
        std::mem::forget(buf);
        ptr
    }

    /// # Safety
    /// `ptr` must have been returned by `cpf_alloc(len)` and not yet deallocated.
    #[no_mangle]
    pub unsafe extern "C" fn cpf_dealloc(ptr: *mut u8, len: usize) {
        if ptr.is_null() || len == 0 {
            return;
        }
        let _ = Vec::from_raw_parts(ptr, 0, len);
    }

    /// Inspect `len` bytes starting at `ptr` and store the UTF-8 JSON report in the result buffer.
    ///
    /// Returns `0` when the image parses cleanly, or `1` when inspection reports an error.
    ///
    /// # Safety
    /// If `len > 0`, `ptr` must be valid for reads of `len` bytes.
    #[no_mangle]
    pub unsafe extern "C" fn cpf_inspect_bytes(ptr: *const u8, len: usize) -> i32 {
        let slice = if len == 0 {
            &[]
        } else if ptr.is_null() {
            LAST_RESULT.with(|r| {
                *r.borrow_mut() =
                    b"{\"status\":\"error\",\"error\":\"null input pointer\"}".to_vec();
            });
            return 1;
        } else {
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

    #[no_mangle]
    pub extern "C" fn cpf_result_ptr() -> *const u8 {
        LAST_RESULT.with(|r| r.borrow().as_ptr())
    }

    #[no_mangle]
    pub extern "C" fn cpf_result_len() -> usize {
        LAST_RESULT.with(|r| r.borrow().len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_inspect::crc32_ieee;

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

    #[test]
    fn inspect_bytes_json_reports_valid_png_and_invalid_bytes() {
        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&16u32.to_be_bytes());
        ihdr.extend_from_slice(&8u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
        png.extend_from_slice(&png_chunk(b"IEND", &[]));

        let ok = inspect_bytes_json(&png);
        assert!(ok.starts_with("{\"status\":\"ok\""), "got: {ok}");
        assert!(ok.contains("\"format\":\"png\""));
        assert!(ok.contains("\"width_px\":16"));
        assert!(ok.contains("\"height_px\":8"));

        let err = inspect_bytes_json(b"not-an-image");
        assert!(err.starts_with("{\"status\":\"error\""), "got: {err}");
    }
}
