# creator-preflight

イラストレーター・クリエイター向けの**ゼロ外部依存（Rust `std` のみ）**・決定論的納品検品 / 来歴記録 / Embargo 公開ゲート CLI および Phase 1 OKF テンプレート集です。

## 設計原則

- **原本不変（Copy-on-Write）**: `masters/` などの入力ファイルは常に読み取り専用で扱い、書き出しは必ず別の `--out-dir` へ新規出力します（同一ディレクトリ出力は終了コード `2` で拒否）。
- **決定論的終了コード**: `0`（合格・許可）、`1`（検品不合格・Embargo 未解禁・未登録素材）、`2`（設定・スキーマ・Copy-on-Write 違反・I/O エラー）。
- **ゼロ外部依存**: Rust 標準ライブラリのみで完結し、オフライン環境・CI でも数秒で単一バイナリ化できます。

## サブコマンド

```bash
# 1. 納品前検品（解像度・DPI・カラーモード・透過・容量・EXIF/XMP/PNGテキスト残存・第三者素材ホワイトリスト）
creator-preflight check templates/project.okf.yaml \
  --input dist/clienta_kv_v1.png \
  --rights templates/rights.okf.yaml \
  --whitelist templates/assets-whitelist.okf.yaml \
  --json

# 2. 公開可否・Embargo ゲート判定（public-sync 等からの呼び出し用）
creator-preflight verify-embargo templates/project.okf.yaml --json

# 3. マイルストーン来歴記録（SHA-256 を provenance.json へ追記、原本は無変更）
creator-preflight record-provenance templates/project.okf.yaml \
  --tag v1-rough \
  --master masters/clienta_kv_v1.psd \
  --out provenance.json

# 4. 公開用書き出し（Embargo 通過時のみ PNG/JPEG の EXIF/XMP/tEXt 等を剥離して別フォルダへ出力）
creator-preflight export-public templates/project.okf.yaml \
  --input dist/clienta_kv_v1.png \
  --out-dir public/
```

## 同梱テンプレート（`templates/`）

- `templates/project.okf.yaml`: 案件マニフェスト（`type: Project`）
- `templates/rights.okf.yaml`: 権利台帳（`type: RightsRecord`）
- `templates/assets-whitelist.okf.yaml`: 第三者素材商用 OK ホワイトリスト（`type: AssetWhitelist`）
- `templates/contract-checklist.md`: 契約書チェックリスト

## ビルド・テスト

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo build --release
```
