# iPadOS / iOS Safari 向け Wasm ローカル検品・メタデータ除去ガイド

`creator_preflight.wasm` は外部依存ゼロ・WASI/JS import ゼロの WebAssembly モジュールです。
iPad / iPhone の Safari 上で画像ファイルをメモリに読み込んでそのまま検査・メタデータ除去を行うため、**サーバー送信ゼロ（NDA 安全）**で解像度・DPI・カラーモード・透過・メタデータ残存・破損チェックと公開前クリーニングができます。

## 1. 検査範囲と終了コードの違い

| 項目 | Wasm C-ABI (`creator_preflight.wasm`) | CLI (`creator-preflight check`) | CLI (`creator-preflight verify-embargo`) |
| --- | --- | --- | --- |
| 対象 | PNG / JPEG / PSD のヘッダ・CRC/EOI・メタデータ検査、PNG / JPEG のインメモリ除去 | 画像検査に加え `rights.okf.yaml`・`deliverables`・第三者素材ホワイトリスト | `project.okf.yaml` / `rights.okf.yaml` に基づく Embargo 解禁判定 |
| 戻り値 | `0`（成功）/ `1`（エラー） | `0`（合格）/ `1`（検品不合格）/ `2`（設定・スキーマ・I/O エラー） | `0`（公開許可）/ `1`（未解禁・拒否）/ `2`（設定・スキーマ・I/O エラー） |
| 実行場所 | ブラウザ内メモリ（外部通信なし） | macOS / Windows / Linux ローカル | macOS / Windows / Linux ローカル |

### メタデータ除去の対象範囲

- **PNG**: `tEXt`・`iTXt`・`zTXt`・`eXIf`・`tIME` チャンクおよび `IEND` 以降の末尾バイトを除去します。作品の色味変化を防ぐため **`iCCP` カラープロファイルは意図的に保持**します。
- **JPEG**: `APP1..=APP15`（Exif / XMP / ICC `APP2` 等）・`COM`・非 JFIF `APP0`・JFIF 埋め込みサムネイル、および `EOI` 以降の末尾バイトを除去します。
- **PSD**: 公開向けには非対応のためエラー（`rc === 1`）を返します。PNG または JPEG に書き出してから処理してください。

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
| `cpf_inspect_bytes` | `(ptr: *const u8, len: usize) -> i32` | バイト列を検査し、結果 UTF-8 JSON を内部バッファへ格納。**常に `LAST_OUTPUT` をクリア**して前回出力の誤再利用を防止。`0` = OK、`1` = error |
| `cpf_strip_bytes` | `(ptr: *const u8, len: usize) -> i32` | PNG / JPEG のメタデータをインメモリで除去し、検証 JSON を `LAST_RESULT`、除去済みバイト列を `LAST_OUTPUT` へ格納。エラー / null / PSD 時は `LAST_OUTPUT` をクリア。`0` = OK、`1` = error |
| `cpf_result_ptr` | `() -> *const u8` | 直近結果の UTF-8 JSON 先頭ポインタ。**次回呼び出し前にコピー必須**、**`cpf_dealloc` 禁止**。`cpf_result_len() == 0` のときは `0x1` 等の非 null dangling pointer が返るため参照しないこと |
| `cpf_result_len` | `() -> usize` | 直近結果のバイト長（初回呼び出し前は `0`） |
| `cpf_output_ptr` | `() -> *const u8` | 直近の成功した `cpf_strip_bytes` 出力バイト列の先頭ポインタ。**次回 `cpf_inspect_bytes` / `cpf_strip_bytes` 呼び出し前にコピー必須**、**`cpf_dealloc` 禁止**。`cpf_output_len() == 0` のときは参照しないこと |
| `cpf_output_len` | `() -> usize` | 直近の成功した `cpf_strip_bytes` 出力バイト長（エラー時・`cpf_inspect_bytes` 実行後は `0`） |

`cpf_result_ptr()` および `cpf_output_ptr()` の値は次の `cpf_inspect_bytes()` または `cpf_strip_bytes()` 呼び出しで無効化・クリアされるため、JS 側で必ず即座にコピーしてください。

## 4. ブラウザ（Safari）最小呼び出し例

```html
<!-- 外部 CDN / fetch 送信なし（ローカル同一オリジンで配信） -->
<input id="file" type="file" accept=".png,.jpg,.jpeg,.psd" />
<button id="strip" type="button">メタデータを除去して保存</button>
<pre id="out"></pre>
<script type="module">
  const res = await fetch('./creator_preflight.wasm');
  const { instance } = await WebAssembly.instantiateStreaming(res, {});
  const {
    memory,
    cpf_alloc,
    cpf_dealloc,
    cpf_inspect_bytes,
    cpf_strip_bytes,
    cpf_result_ptr,
    cpf_result_len,
    cpf_output_ptr,
    cpf_output_len,
  } = instance.exports;
  const decoder = new TextDecoder('utf-8');

  async function runWasm(file, fn) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const ptr = cpf_alloc(bytes.length);
    if (ptr === 0 && bytes.length > 0) throw new Error('Wasm memory allocation failed');
    try {
      if (bytes.length > 0) new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
      const rc = fn(ptr, bytes.length);
      const rPtr = cpf_result_ptr();
      const rLen = cpf_result_len();
      const json = rLen > 0 ? decoder.decode(new Uint8Array(memory.buffer, rPtr, rLen)) : '{}';
      const oPtr = cpf_output_ptr();
      const oLen = cpf_output_len();
      // 次回呼び出しで無効になるため即座にコピーする
      const cleaned = oLen > 0 ? new Uint8Array(memory.buffer, oPtr, oLen).slice() : null;
      return { rc, result: JSON.parse(json), cleaned };
    } finally {
      if (ptr !== 0) cpf_dealloc(ptr, bytes.length);
    }
  }

  document.getElementById('file').addEventListener('change', async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const { rc, result } = await runWasm(file, cpf_inspect_bytes);
    document.getElementById('out').textContent = JSON.stringify({ rc, result }, null, 2);
  });

  document.getElementById('strip').addEventListener('click', async () => {
    const file = document.getElementById('file').files?.[0];
    if (!file) return;
    const { rc, result, cleaned } = await runWasm(file, cpf_strip_bytes);
    document.getElementById('out').textContent = JSON.stringify({ rc, result }, null, 2);
    if (rc === 0 && cleaned) {
      const url = URL.createObjectURL(new Blob([cleaned], { type: file.type || 'application/octet-stream' }));
      const a = document.createElement('a');
      a.href = url;
      a.download = `clean-${file.name}`;
      a.click();
      URL.revokeObjectURL(url);
    }
  });
</script>
```

> **メモリ再配置の注意**: `new Uint8Array(memory.buffer, ...)` のビューは `cpf_alloc` / `cpf_inspect_bytes` / `cpf_strip_bytes` の呼び出しで線形メモリが拡張（grow）されると detached になるため、必ず各呼び出しの**直後**に `memory.buffer` を参照し直してください。

## 5. JSON 出力スキーマ

### 検査（`cpf_inspect_bytes`, `rc === 0`）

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

### メタデータ除去（`cpf_strip_bytes`, `rc === 0`）

```json
{
  "status": "ok",
  "format": "png",
  "width_px": 2480,
  "height_px": 3508,
  "input_bytes": 125000,
  "output_bytes": 123456,
  "bytes_saved": 1544,
  "removed_chunks": 2,
  "input_sha256": "<64-hex>",
  "output_sha256": "<64-hex>"
}
```

### エラー時（`rc === 1`）

```json
{
  "status": "error",
  "error": "corrupted PNG chunk 'IHDR': CRC mismatch (...)"
}
```
