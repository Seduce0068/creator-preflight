---
type: Guide
title: "creator-preflight integrations (macOS / Windows / iPadOS・iOS / public-sync / policy-guard)"
description: "Drop-in integration patterns for creator environments (macOS, Windows, iPadOS/iOS), embargo-gated publishing, and Copy-on-Write master protection."
tags:
  - creator-preflight
  - public-sync
  - policy-guard
  - git-lfs
generated:
  by: "gemini"
  at: "2026-12-30T16:18:00+09:00"
status: "active"
---

## 1. インストール（プラットフォーム別）

GitHub Releases の配布アーカイブ（すべて `creator-preflight-<target>/` フォルダ入り、`SHA256SUMS.txt` で検証可）を展開し、常設の `PATH` 配下に配置します。

- **macOS（Apple Silicon）**: `creator-preflight-aarch64-apple-darwin.tar.gz`
- **macOS（Intel）**: `creator-preflight-x86_64-apple-darwin.tar.gz`
  - 署名なしバイナリの初回起動時に Gatekeeper にブロックされる場合は、展開先で `xattr -d com.apple.quarantine creator-preflight` を実行します。
- **Windows（x64）**: `creator-preflight-x86_64-pc-windows-msvc.zip`
  - `C:\Tools\creator-preflight\` 等に展開し、ユーザー環境変数 `PATH` に追加します。
- **Linux（x86_64 / aarch64）**: `creator-preflight-{x86_64,aarch64}-unknown-linux-gnu.tar.gz`
- **Wasm（iPadOS / iOS Safari ローカル完結）**: `creator-preflight-wasm32-unknown-unknown.tar.gz`（`creator_preflight.wasm` と `wasm-safari-guide.md` を同梱）
- **ソースビルド**: `cargo install --path . --locked`

デスクトップの右クリックメニューやショートカットは最小限の `PATH` で起動することが多いため、
`creator-preflight` バイナリを `/usr/local/bin`・`~/.cargo/bin`・`C:\Tools\creator-preflight` 等の常設パスに配置してください。

## 2. 脱ターミナルのワンクリック実行（macOS / Windows / iPadOS・iOS）

`creator-preflight init` が生成するラッパーは複数ファイルのドラッグ＆ドロップに対応し、
全ファイルを検品したうえで最大の終了コード（`0`/`1`/`2`）を返します。

### macOS（Finder クイックアクション / Automator）

1. **Automator** を起動し、新規ドキュメントで **クイックアクション** を選択します。
2. ワークフローが受け取る項目を「**イメージファイル**」（または「ファイルまたはフォルダ」）、検索対象を「**Finder**」にします。
3. 「**シェルスクリプトを実行**」アクションを追加し、入力の引き渡し方法を「**引数として**」にして以下を貼り付けます。

```sh
export PATH="/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin:$PATH"
/path/to/project/scripts/check-delivery.sh "$@"
```

4. 名前（例: `creator-preflight で検品`）を付けて保存すると、Finder の右クリック → **クイックアクション** から複数ファイルを一括検品できます。

### Windows（ドラッグ＆ドロップ / 「送る」メニュー）

- **送る（SendTo）登録**: `Win + R` → `shell:sendto` を開き、`scripts/check-delivery.ps1` を起動するショートカットを配置します。
- **ショートカットのリンク先**:

```text
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "C:\path\to\project\scripts\check-delivery.ps1"
```

- 複数の PNG / JPEG / PSD をショートカットへドラッグ＆ドロップするか、右クリック → **送る** から即座に検品できます。

### iPadOS / iOS（Procreate / CLIP STUDIO PAINT 向け導線）

iPadOS / iOS では署名なし CLI バイナリを直接実行できないため、以下の 2 導線を推奨します。

1. **クラウド同期フォルダ連携（今すぐ運用可能）**: Procreate や CLIP STUDIO PAINT から iCloud Drive / OneDrive / Dropbox の案件フォルダ（`dist/` 等の同期フォルダ）へ書き出し、同じフォルダを同期している Mac / Windows 側で `scripts/check-delivery.sh`（macOS / Linux）または `scripts/check-delivery.ps1`（Windows、案件フォルダの `meta/`・`scripts/` を含めて同期するかローカルラッパーへファイルパスを渡す）を実行します。
2. **ローカル完結 Wasm 版（Safari 対応・サーバー送信ゼロ）**: コアライブラリ（`creator_preflight`）は外部依存ゼロの純粋 Rust で、`wasm32-unknown-unknown` ターゲットでのビルドを CI で継続検証しています。iPad / iPhone の Safari 上でファイルを選ぶだけで外部送信なし（NDA 安全）に画像ヘッダ・構造・メタデータを検品できる薄い静的 Web UI を Phase 3 で追加予定です（現行 Wasm C-ABI は戻り値 `0`/`1` で、`rights.okf.yaml`・Embargo・`deliverables` 仕様検証を行う CLI の `0`/`1`/`2` とは別範囲）。

## 3. `public-sync` Embargo ゲート

公開同期パイプラインで各案件ディレクトリを同期する直前に、`creator-preflight verify-embargo` を直接呼び出します。
終了コード `0` 以外（未解禁・`nda_private`・`portfolio_only`・スキーマ欠落）の案件は同期対象から物理的に除外してください。

```sh
for dir in projects/*/; do
  if ! creator-preflight verify-embargo "$dir/meta/project.okf.yaml" --rights "$dir/meta/rights.okf.yaml" --json >/dev/null; then
    echo "skip (embargo/rights blocked): $dir" >&2
    continue
  fi
  # public/ 配下のみを同期対象とする（masters/ や meta/ は同期しない）
  rsync -a --delete "$dir/public/" "$PUBLIC_DEST/$(basename "$dir")/"
done
```

## 4. `policy-guard` 連携（原本不変 & 対外送信保護）

`policy-guard` 側の Lean 4 定理セット（形式検証済み）を変更する場合は、`lake build --wfail` および
`CheckAxioms.lean` / `CheckPropertiesAxioms.lean` の全証明検証を必須とします。

### 導入済みルール

1. **`masters/` 破壊保護（`creatorMasterWrite`）**: [Seduce0068/policy-guard#75](https://github.com/Seduce0068/policy-guard/pull/75) でマージ済み（`e71115b03258beb6f7dfce3132d3b60053307b81`）。
   - **対象判定（誤検知対策）**: プロジェクト直下の `meta/project.okf.yaml` が通常ファイル（非 symlink）で `type: Project` かつ `generated.by: "creator-preflight"` の場合のみ有効。解決後パス（symlink・`..` 展開後）がそのプロジェクトの `masters/` 配下を指す書き込み・削除・移動・属性変更・破壊的 git 操作を無条件に `deny`（`humanApproved` / `recoverable` では解除不可、読み取り専用アクセスや無関係な `masters/` は `allow`）。
   - **適用範囲の注意**: shell コマンド経由の hook（出力リダイレクト、`rm`/`unlink`/`rmdir`/`mv`/`cp`/`install`/`ln`/`touch`/`mkdir`/`tee`/`truncate`/`shred`/`dd of=`/`chmod`/`chown`/`chgrp`/in-place `sed`・`perl`、および `git rm`/`mv`/`restore`/`checkout`/`clean`〈`--cached` / `--staged` 単独・dry-run は除外〉）が対象です。任意のインタプリタスクリプトや非 shell ファイル編集ツールは hook の対象外のため、`git lfs lock` や OS 側の読み取り専用権限と併用してください。

### 今後の連携案

1. **未検品ファイルの対外送信保護**: メール添付・Drive 共有・外部アップロード等の対外送信前に
   `creator-preflight check` の終了コード `0` 証跡がない場合は `forceAsk` または `deny`。

## 5. 次の拡張候補（Phase 3）

- **iPadOS / iOS ローカル完結 Wasm UI**: サーバー送信ゼロのブラウザ検品フロントエンド。
- **画像ピクセル処理（オプトイン feature `image-ops`）**: ゼロ依存コアを維持しつつ、`--max-px` リサイズ・
  `--watermark` 透かし合成・孤立ゴミピクセル検出を追加。
- **常駐ランナー連携**: 書き出しフォルダ監視 → `record-provenance` 自動追記・`check` 自動実行 →
  納品・請求メール下書き生成（送信は HITL 人間承認必須）。
