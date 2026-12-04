# agx-wasm

WebAssembly / TypeScript bindings for [agx-core](../agx-core/README.md),
for browsers, Node, Deno, or any wasm-bindgen host.

> **Status:** `scan_pii` and `version` work. `load` is exported but
> currently throws on wasm32: agx-core's parsers still read from a
> filesystem path, which wasm32 doesn't have. Bytes-first parser entry
> points are planned. To parse sessions today, use the `agx` CLI, the
> `agx-mcp` server, or the Python bindings.

## Build

```sh
cargo install wasm-pack
cd crates/agx-wasm

wasm-pack build --target web        # for <script type="module">
wasm-pack build --target nodejs     # for `require("./pkg")` / `import` in Node
wasm-pack build --target bundler    # for webpack / vite / rollup / esbuild
```

Each target produces a `pkg/` with TypeScript declarations.

## JS surface

```js
import init, { scan_pii, version } from "agx-wasm";

await init();  // one-time panic-hook install

// Arbitrary-text PII scan.
for (const m of scan_pii("my api key is sk-abc...")) {
  console.log(m.category, m.snippet);
}

console.log(version());
```

## Schema

Once `load` works, every Step object will mirror the stable JSON schema documented in
[docs/eval-integration.md](https://github.com/brevity1swos/agx/blob/main/docs/eval-integration.md)
— same field names the CLI's `--export json` emits, same shape the
Python `agx.load` returns. Contract is versioned across the three
surfaces.

## Why bytes, not paths?

WASM doesn't get a filesystem by default. The JS side owns I/O
(File / Blob / fetch / fs.readFileSync / Deno.readFile) and passes
raw bytes in, and format detection and parsing will happen in the Rust
wasm once the parsers accept bytes.

## Distribution

Published to npm as `agx-wasm` by `.github/workflows/wasm-packages.yml`
when release-plz tags an agx-core release (`agx-core-v*`). The package
version follows agx-core's.

## License

Dual-licensed under MIT OR Apache-2.0.
