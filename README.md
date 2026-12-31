# creator-preflight

イラストレーター・クリエイター向けの**ゼロ外部依存（Rust `std` のみ）**・決定論的納品検品 / 来歴記録 / Embargo 公開ゲート CLI および Phase 1 OKF テンプレート集です。

## 設計原則

- **原本不変（Copy-on-Write）**: `masters/` などの入力ファイルは常に読み取り専用で扱い、書き出しは必ず別の `--out-dir` へ新規出力します（同一・配下ディレクトリ出力、シンボリックリンク経由の別名、既存ファイル上書きはいずれも終了コード `2` で拒否）。
- **Fail-Closed 検証**: `embargo_until` 未指定・空文字・未知キー・不正な RFC 3339 タイムスタンプ・破損 PNG CRC / 欠損 EOI JPEG 等はすべて安全側（拒否・エラー）に倒れます。解禁制限なしを明示する場合は `embargo_until: "none"` を指定してください。
- **決定論的終了コード**: `0`（合格・許可）、`1`（検品不合格・Embargo 未解禁・未登録素材）、`2`（設定・スキーマ・Copy-on-Write 違反・CLI 引数不正・I/O エラー）。
- **ゼロ外部依存**: Rust 標準ライブラリのみで完結し、オフライン環境・CI でも数秒で単一バイナリ化できます。

## サブコマンド

```bash
# 1. 納品前検品（解像度・DPI・カラーモード・透過・容量・EXIF/XMP/PNGメタデータ残存・第三者素材ホワイトリスト）
creator-preflight check templates/project.okf.yaml \
  --input dist/clienta_kv_v1.png \
  --rights templates/rights.okf.yaml \
  --whitelist templates/assets-whitelist.okf.yaml \
  --json

# 2. 公開可否・Embargo ゲート判定（public-sync 等からの呼び出し用、rights.okf.yaml も併用可能）
creator-preflight verify-embargo templates/project.okf.yaml \
  --rights templates/rights.okf.yaml \
  --json

# 3. マイルストーン来歴記録（SHA-256 を provenance.json へ原子的に追記、原本は無変更）
creator-preflight record-provenance templates/project.okf.yaml \
  --tag v1-rough \
  --master masters/clienta_kv_v1.psd \
  --recorded-at 2026-12-30T01:02:00+09:00 \
  --out provenance.json

# 4. 公開用書き出し（Embargo・Rights 通過時のみ PNG/JPEG の EXIF/XMP/tEXt/tIME/末尾トレーラ等を剥離して別フォルダへ出力）
#    --json を付けると成功時に stdout へ検証レポート JSON（status / output_path / format / width / height / input_bytes / output_bytes / bytes_saved / removed_chunks / input_sha256 / output_sha256）を出力
#    エラー時は終了コード 1/2・stdout 空・stderr 平文（check / verify-embargo の exit 1 は判定結果を stdout へ出力する点が異なります）
creator-preflight export-public templates/project.okf.yaml \
  --rights templates/rights.okf.yaml \
  --input dist/clienta_kv_v1.png \
  --out-dir public/ \
  --json
```

## 同梱テンプレート（`templates/`）

- `templates/project.okf.yaml`: 案件マニフェスト（`type: Project`）
- `templates/rights.okf.yaml`: 権利台帳（`type: RightsRecord`）
- `templates/assets-whitelist.okf.yaml`: 第三者素材商用 OK ホワイトリスト（`type: AssetWhitelist`）
- `templates/contract-checklist.md`: 契約書チェックリスト（OKF フロントマター付き）

## ビルド・テスト

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo build --release
```

## Phase 2: 案件初期化 & 連携ヘルパー

```bash
# 5. 3層ハイブリッド Git 構成 + OKF テンプレート + ワンクリックラッパーを一括生成
creator-preflight init projects/2026-001-client-a \
  --project-id 2026-001-client-a \
  --title "Client A Key Visual" \
  --client "Client A" \
  --visibility nda_private \
  --embargo-until 2027-03-01T00:00:00+09:00
```

- `docs/integrations.md`: `public-sync`・`policy-guard`・デスクトップ右クリック/ドラッグ＆ドロップ連携ガイド。

## プラットフォーム別配布・ブラウザ連携

- **macOS（Apple Silicon / Intel）**: GitHub Releases の `creator-preflight-aarch64-apple-darwin.tar.gz` / `creator-preflight-x86_64-apple-darwin.tar.gz`（Gatekeeper 解除・Finder クイックアクション設定は `docs/integrations.md` 参照）。
- **Windows（x64）**: `creator-preflight-x86_64-pc-windows-msvc.zip`（`shell:sendto` ドラッグ＆ドロップ登録は `docs/integrations.md` 参照）。
- **Linux（x86_64 / aarch64）**: `creator-preflight-{x86_64,aarch64}-unknown-linux-gnu.tar.gz`。
- **iPadOS / iOS（NDA 安全・ローカル完結）**: クラウド同期フォルダ連携（iCloud Drive / OneDrive / Dropbox）に加え、GitHub Releases の `creator-preflight-wasm32-unknown-unknown.tar.gz`（`creator_preflight.wasm` + `wasm-safari-guide.md` 同梱、`SHA256SUMS.txt` で検証可）を配布します。

```bash
# ローカル完結 Wasm バイナリのビルド
rustup target add wasm32-unknown-unknown
cargo build --lib --release --target wasm32-unknown-unknown --locked
```

Safari 向け呼び出し例・C-ABI 契約は `docs/wasm-safari-guide.md`、変更履歴は `CHANGELOG.md` を参照してください。

### 配布物のダウンロード & SHA-256 検証（`v0.1.0`）

最新リリース: [Seduce0068/creator-preflight v0.1.0](https://github.com/Seduce0068/creator-preflight/releases/tag/v0.1.0)

```bash
# macOS (Apple Silicon / Intel)
shasum -a 256 -c SHA256SUMS.txt --ignore-missing

# Linux (x86_64 / aarch64)
sha256sum -c --ignore-missing SHA256SUMS.txt
```

```powershell
# Windows (PowerShell)
Get-FileHash .\creator-preflight-x86_64-pc-windows-msvc.zip -Algorithm SHA256
# 出力されたハッシュ値を SHA256SUMS.txt の該当行と照合してください
```
