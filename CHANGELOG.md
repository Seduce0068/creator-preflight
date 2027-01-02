# Changelog

All notable changes to `creator-preflight` are documented in this file.

## [Unreleased]

### Added
- **`export-public --json` dimensions & byte savings (#24, #25)**: added `format`, `width`, `height`, and `bytes_saved` to `ExportResult` and the JSON verification report (preserving all existing keys and error contracts); documented the updated field list in `README.md`.
- **In-memory Wasm metadata stripping (#31)**: extracted `strip_metadata_bytes` in `src/export.rs` (with `checked_add` guards for `wasm32`), added `strip_metadata_bytes_json` and `cpf_strip_bytes` / `cpf_output_ptr` / `cpf_output_len` exports in `src/wasm.rs` (clearing `LAST_OUTPUT` on error/null and across `cpf_inspect_bytes` calls), expanded CI/release Wasm smoke checks to all 8 symbols, and updated `docs/wasm-safari-guide.md`.
- **CI security & harness guards (#29)**: added `pr-harness-guard.yml` and `secret-scan.yml` workflows.
- **Renovate shared preset (#28)**: adopted `Seduce0068/workflows` Renovate preset.
- **Export & parser regression tests (#26, #27, #30)**: added JPEG `format`/dimension/`bytes_saved` assertions and `image_inspect` malformed-input unit tests.

## [0.1.0] - 2026-12-31

### Added
- **Phase 1 CLI & OKF templates (#1)**: zero-dependency Rust `std`-only CLI (`check`, `verify-embargo`, `record-provenance`, `export-public`) with Fail-Closed validation, Copy-on-Write master protection, deterministic exit codes (`0`/`1`/`2`), and OKF templates under `templates/`.
- **Phase 2 project scaffolder & integration guide (#3)**: `creator-preflight init` for generating 3-layer creator projects (`masters/`, `work/`, `dist/`, `public/`, `meta/`, `scripts/`), drag-and-drop launchers (`check-delivery.sh` / `check-delivery.ps1`), and `docs/integrations.md`.
- **Cross-platform release workflow (#4, #17, #18)**: automated `--locked` builds for Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`), macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`), Windows (`x86_64-pc-windows-msvc`), and Wasm (`wasm32-unknown-unknown` with `creator_preflight.wasm` + `wasm-safari-guide.md`), with unified `creator-preflight-<target>/` archives, `SHA256SUMS.txt`, tag-to-`Cargo.toml` version verification, `GH_REPO` resolution, and idempotent release publishing.
- **Creator platform guides & CI hardening (#6)**: macOS (Apple Silicon / Intel, Gatekeeper removal, Automator Quick Action), Windows (`shell:sendto` registration), and iPadOS / iOS (iCloud Drive / OneDrive / Dropbox sync and zero-upload Wasm direction) guides; CI enforces `--locked`, `persist-credentials: false`, and `wasm32-unknown-unknown` build checks.
- **Zero-dependency Wasm inspection API (#7)**: `src/wasm.rs` (`inspect_bytes_json` and `#[cfg(target_arch = "wasm32")]` C-ABI exports `cpf_alloc`, `cpf_dealloc`, `cpf_inspect_bytes`, `cpf_result_ptr`, `cpf_result_len`), `[lib] crate-type = ["cdylib", "rlib"]` emitting `creator_preflight.wasm`, and CI `wasm32` clippy + release build checks.
- **iPadOS / iOS Safari Wasm guide (#9)**: `docs/wasm-safari-guide.md` covering C-ABI memory contracts, `cpf_result_ptr()` dangling-pointer guard, PNG/JPEG/PSD JSON schema (`color_mode` + `has_alpha`, nullable `dpi`), and `check` vs `verify-embargo` separation.
- **`export-public --json` verification report (#10)**: `--json` flag emitting `status`, `output_path`, `input_bytes`, `output_bytes`, `removed_chunks`, `input_sha256`, and `output_sha256` (reusing zero-dependency `sha256_bytes_hex`), with error output aligned to plain-text stderr (exit `1`/`2`, empty stdout).
- **`policy-guard` `masters/` write protection docs (#13, #14)**: documented the merged `creatorMasterWrite` rule ([Seduce0068/policy-guard#75](https://github.com/Seduce0068/policy-guard/pull/75)) in `docs/integrations.md`, including the non-symlink `meta/project.okf.yaml` opt-in marker contract and shell-hook scope boundaries.
- **Wasm C-ABI export smoke checks (#19)**: verified the 5 exported symbols (`cpf_alloc`, `cpf_dealloc`, `cpf_inspect_bytes`, `cpf_result_ptr`, `cpf_result_len`) in both CI and `release.yml`, plus non-empty `wasm-safari-guide.md` bundling.

### Fixed
- **PSD / provenance lock hardening (#2)**: strict PSD structure checks, `O_NOFOLLOW` lock file handling, and bounded lock wait timeouts.
- **Project init rollback & edge tests (#5)**: ancestor-directory rollback tracking on `init` failures, sanitized rollback failure warnings, `portfolio_only`/`nda_private` and `ENOTDIR` edge tests, and `Cargo.lock` for reproducible `--locked` builds.
- **32-bit PNG chunk length overflow guard (#7)**: `payload_end.checked_add(4)` prevents overflow/trap on crafted PNG inputs in `wasm32` builds.
- **`init` empty target guard (#15, #16)**: `init_project` rejects empty or whitespace-only `target_dir` values (exit `2`, empty stdout, plain-text stderr) instead of scaffolding into the current working directory, backed by CLI integration coverage in `tests/integration.rs`.
- **Linux `aarch64` release cross-linker sysroot (#21)**: explicitly installed `libc6-dev-arm64-cross` in `.github/workflows/release.yml` to resolve missing `crti.o` under `--no-install-recommends`; verified 6/6 targets pass in dry-run [#52871376946](https://github.com/Seduce0068/creator-preflight/actions/runs/52871376946).
