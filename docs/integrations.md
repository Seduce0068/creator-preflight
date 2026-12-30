---
type: Guide
title: "creator-preflight integrations (public-sync / policy-guard / desktop launchers)"
description: "Drop-in integration patterns for embargo-gated publishing, Copy-on-Write master protection, and non-terminal drag-and-drop checks."
tags:
  - creator-preflight
  - public-sync
  - policy-guard
  - git-lfs
generated:
  by: "gemini"
  at: "2026-12-30T13:45:00+09:00"
status: "active"
---

## 1. インストール（PATH 配置）

```sh
cargo install --path .
```

デスクトップの右クリックメニューやショートカットは最小限の `PATH` で起動することが多いため、
`creator-preflight` バイナリを `/usr/local/bin`・`~/.cargo/bin` 等の常設パスに配置してください。

## 2. `public-sync` Embargo ゲート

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

## 3. `policy-guard` 連携案（原本不変 & 対外送信保護）

`policy-guard` 側の Lean 4 定理セット（形式検証済み）を変更する場合は、`lake build --wfail` および
`CheckAxioms.lean` / `CheckPropertiesAxioms.lean` の全証明検証を必須とします。

推奨する 2 ルール:

1. **`masters/` 破壊保護**: エージェントのファイル書き込み・削除・移動コマンドの対象パスが
   `masters/` 配下を指す場合は無条件に `deny`（読み取り専用アクセスのみ許可）。
2. **未検品ファイルの対外送信保護**: メール添付・Drive 共有・外部アップロード等の対外送信前に
   `creator-preflight check` の終了コード `0` 証跡がない場合は `forceAsk` または `deny`。

## 4. 脱ターミナルのワンクリック実行（Phase 2）

`creator-preflight init` が生成するラッパーは複数ファイルのドラッグ＆ドロップに対応し、
全ファイルを検品したうえで最大の終了コード（`0`/`1`/`2`）を返します。

- **Linux / macOS**: `scripts/check-delivery.sh <file> [more-files...]`
- **Windows（ショートカット / 送るフォルダ）**:
  `powershell.exe -NoProfile -ExecutionPolicy Bypass -File "C:\path\to\project\scripts\check-delivery.ps1"`

## 5. 次の拡張候補（Phase 3）

- **画像ピクセル処理（オプトイン feature `image-ops`）**: ゼロ依存コアを維持しつつ、`--max-px` リサイズ・
  `--watermark` 透かし合成・孤立ゴミピクセル検出を追加。
- **常駐ランナー連携**: 書き出しフォルダ監視 → `record-provenance` 自動追記・`check` 自動実行 →
  納品・請求メール下書き生成（送信は HITL 人間承認必須）。
