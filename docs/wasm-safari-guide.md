# iPadOS / iOS Safari 向け Wasm ローカル検品ガイド

`creator_preflight.wasm` は外部依存ゼロ・WASI/JS import ゼロの WebAssembly モジュールです。
iPad / iPhone の Safari 上で画像ファイルをメモリに読み込んでそのまま検査するため、**サーバー送信ゼロ（NDA 安全）**で解像度・DPI・カラーモード・透過・メタデータ残存・破損チェックを行えます。

## 1. 検査範囲と終了コードの違い

| 項目 | Wasm C-ABI (`creator_preflight.wasm`) | CLI (`creator-preflight check`) | CLI (`creator-preflight verify-embargo`) |
| --- | --- | --- | --- |
| 対象 | PNG / JPEG / PSD のヘッダ・CRC/EOI・メタデータ | 画像検査に加え `rights.okf.yaml`・`deliverables`・第三者素材ホワイトリスト | `project.okf.yaml` / `rights.okf.yaml` に基づく Embargo 解禁判定 |
| 戻り値 | `0`（解析成功）/ `1`（解析エラー） | `0`（合格）/ `1`（検品不合格）/ `2`（設定・スキーマ・I/O エラー） | `0`（公開許可）/ `1`（未解禁・拒否）/ `2`（設定・スキーマ・I/O エラー） |
| 実行場所 | ブラウザ内メモリ（外部通信なし） | macOS / Windows / Linux ローカル | macOS / Windows / Linux ローカル |

> `scripts/check-delivery.sh` / `scripts/check-delivery.ps1` が呼ぶのは `creator-preflight check` のみで、Embargo 判定は行いません。公開・納品の最終ゲートでは、iCloud Drive / OneDrive / Dropbox 等の同期フォルダ経由で Mac / Windows 側から `creator-preflight verify-embargo meta/project.okf.yaml --rights meta/rights.okf.yaml`（公開書き出しは `export-public`）もあわせて実行してください（`docs/integrations.md` 参照）。

## 2. ビルド方法

```bash
rustup target add wasm32-unknown-unknown
cargo build --lib --release --target wasm32-unknown-unknown --locked
# 出力: target/wasm32-unknown-unknown/release/creator_preflight.wasm
```

## 3. エクスポート関数（C-ABI）

| 関数 | シグネチャ | 説明 |
| --- | --- | --- |
| `cpf_alloc` | `(len: usize) -> *mut u8` | Wasm 線形メモリに `len` バイト（アラインメント 1）確保。`len == 0` / 上限超過 / 失敗時は `0`（null）を返す |
| `cpf_dealloc` | `(ptr: *mut u8, len: usize)` | `cpf_alloc(len)` が返したポインタを同じ `len` で **1 回だけ**解放 |
| `cpf_inspect_bytes` | `(ptr: *const u8, len: usize) -> i32` | バイト列を検査し、結果 UTF-8 JSON を内部バッファへ格納。`0` = OK、`1` = error |
| `cpf_result_ptr` | `() -> *const u8` | 直近結果の UTF-8 JSON 先頭ポインタ。**次回呼び出し前にコピー必須**、**`cpf_dealloc` 禁止**。初回呼び出し前や `cpf_result_len() == 0` のときは `0x1` 等の非 null dangling pointer が返るため参照しないこと |
| `cpf_result_len` | `() -> usize` | 直近結果のバイト長（初回呼び出し前は `0`） |

`cpf_result_ptr()` の値は次の `cpf_inspect_bytes()` 呼び出しで無効になるため、JS 側で必ず即座に `TextDecoder` 等でコピーしてください。

## 4. ブラウザ（Safari）最小呼び出し例

```html
<!-- 外部 CDN / fetch 送信なし（ローカル同一オリジンで配信） -->
<input id="file" type="file" accept=".png,.jpg,.jpeg,.psd" />
<pre id="out"></pre>
<script type="module">
  const res = await fetch('./creator_preflight.wasm');
  const { instance } = await WebAssembly.instantiateStreaming(res, {});
  const { memory, cpf_alloc, cpf_dealloc, cpf_inspect_bytes, cpf_result_ptr, cpf_result_len } = instance.exports;
  const decoder = new TextDecoder('utf-8');

  document.getElementById('file').addEventListener('change', async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const bytes = new Uint8Array(await file.arrayBuffer());
    const ptr = cpf_alloc(bytes.length);
    if (ptr === 0 && bytes.length > 0) throw new Error('Wasm memory allocation failed');
    try {
      if (bytes.length > 0) new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
      const rc = cpf_inspect_bytes(ptr, bytes.length);
      const outPtr = cpf_result_ptr();
      const outLen = cpf_result_len();
      const json = outLen > 0 ? decoder.decode(new Uint8Array(memory.buffer, outPtr, outLen)) : '{}';
      document.getElementById('out').textContent = JSON.stringify({ rc, result: JSON.parse(json) }, null, 2);
    } finally {
      if (ptr !== 0) cpf_dealloc(ptr, bytes.length);
    }
  });
</script>
```

> **メモリ再配置の注意**: `new Uint8Array(memory.buffer, ...)` のビューは `cpf_alloc` / `cpf_inspect_bytes` の呼び出しで線形メモリが拡張（grow）されると detached になるため、必ず各呼び出しの**直後**に `memory.buffer` を参照し直してください。

## 5. JSON 出力スキーマ

### 正常時（`rc === 0`）

```json
{
  "status": "ok",
  "format": "png",
  "width_px": 2480,
  "height_px": 3508,
  "dpi": 350,
  "color_mode": "RGB",
  "has_alpha": true,
  "size_bytes": 123456,
  "metadata_findings": []
}
```

- `color_mode`: PNG は `"GRAY"` / `"RGB"` に正規化され、透過の有無は `has_alpha` で別途表現します（例: PNG color type 6 は `"color_mode": "RGB", "has_alpha": true`）。JPEG / PSD では `"GRAY"` / `"RGB"` / `"CMYK"` 等を返します。
- `dpi`: 解像度情報が存在しない場合は `null` になります。

### エラー時（`rc === 1`）

```json
{
  "status": "error",
  "error": "corrupted PNG chunk 'IHDR': CRC mismatch (...)"
}
```
