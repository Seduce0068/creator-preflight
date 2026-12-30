//! Zero-dependency in-memory inspection API and `wasm32-unknown-unknown` C-ABI exports.
//!
//! Enables iPadOS / iOS Safari (and any browser) to inspect PNG / JPEG / PSD bytes
//! 100% locally in memory with zero server uploads (NDA-safe).
//!
//! Scope note: this API inspects image headers, CRC/structure, and embedded metadata only.
//! It does not evaluate project `rights.okf.yaml`, embargo windows, or `deliverables` specs;
//! the C-ABI return codes are `0` (parsed OK) and `1` (error), distinct from the CLI `0`/`1`/`2`.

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
    use std::alloc::{alloc, dealloc, Layout};
    use std::cell::RefCell;

    thread_local! {
        static LAST_RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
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
    /// Returns `0` when the image parses cleanly, or `1` on inspection error.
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
            // SAFETY: caller guarantees `ptr` is non-null and valid for `len` bytes.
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

    /// Pointer to the UTF-8 JSON bytes from the most recent `cpf_inspect_bytes` call.
    ///
    /// Contract:
    /// - Copy bytes before calling `cpf_inspect_bytes` again (the next call replaces/drops the buffer).
    /// - Do **not** pass this pointer to `cpf_dealloc`.
    /// - Before any `cpf_inspect_bytes` call, `cpf_result_len()` is `0` and this may return a
    ///   non-null dangling pointer (`0x1`).
    #[no_mangle]
    pub extern "C" fn cpf_result_ptr() -> *const u8 {
        LAST_RESULT.with(|r| r.borrow().as_ptr())
    }

    /// Byte length of the UTF-8 JSON report from the most recent `cpf_inspect_bytes` call.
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
}
