# agx

Terminal step-through viewer for agent session transcripts (Claude Code, Codex, Gemini, OpenAI-compatible, LangChain/LangSmith, Vercel AI SDK, OTel GenAI JSON + binary OTLP). Read-only, terminal-native.

## Layout

- `crates/agx-core/` — all parsers, timeline, pricing, corpus, export, annotations. No TUI deps; published separately.
- `src/` — the `agx` binary (crate `agx-tui`): `main.rs` CLI dispatch, `tui.rs`, `corpus_tui.rs`, `diff_tui.rs`, `replay.rs`.
- `crates/agx-mcp/` (default member), `crates/agx-py/`, `crates/agx-wasm/` (not default members; built with maturin / wasm-pack).
- Format dispatch: `agx_core::loader::load_session`. Detection (`format.rs`) is by content, never by file extension.

## Commands

```bash
cargo test                                          # default members, features off
cargo test --workspace --features otel-proto,notifications
cargo clippy --workspace --all-targets -- -D warnings   # repeat with each feature: otel-proto, notifications, embedding-search
cargo fmt --check
cargo bench --bench agx_bench -- --save-baseline main   # then --baseline main after a perf change
```

Optional features (`otel-proto`, `embedding-search`, `notifications`) are off by default. With a feature off, its entry point must degrade to a no-op or a "rebuild with --features X" message, never a compile or runtime error.

## Invariants

- **Tokens**: `Step.tokens_in` is *uncached* input; `cache_read` / `cache_create` are separate (`cache_create_1h` is a subset of `cache_create`). Providers whose prompt count includes cache (OpenAI, Gemini) must go through `Usage::from_cache_inclusive`, or cached tokens get billed twice.
- **Usage anchoring**: one assistant message may emit several steps; usage + model attach to the *first* only, via `timeline::attach_usage_to_first`. Every parser does this so corpus totals never double-count.
- **Parsers** each own their deserialize types and return `Vec<Step>` built with the shared helpers in `timeline.rs`. Do not unify them behind a shared Entry type. Unknown fields/types degrade (`#[serde(other)]` / `serde_json::Value`), never fail. Checklist for a new format: `docs/adding-a-parser.md`.
- **Fork detection** (Claude Code only): siblings under one `parentUuid` are forks, except tool-result user entries and assistant entries continuing the same `message.id`. Both look like siblings in normal traffic.
- **OTel**: both decoders reduce spans to `otel_json::SpanData` and share `otel_json::build_steps`. Agent-level spans (`invoke_agent` etc.) are dropped when LLM spans exist (they repeat usage). Replayed prompt history in each chat span is skipped by comparing against steps already emitted.
- **Pricing** (`crates/agx-core/src/pricing.rs`): exact, case-insensitive model-name match; unknown model -> `None`, never a guess. Fill rows only from the provider's live pricing page, set `last_verified` to today.
- **Export**: redaction happens once in `export::redacted_steps`, before any writer. Exports are ASCII-only (no emoji); HTML has no JS or external assets.
- **Annotations**: sidecar JSON under `~/.agx/notes/` keyed by FNV-1a of the canonical path (std's hasher is randomly seeded). Writes are atomic via rename; `AGX_HOME` overrides for tests.

## Public contracts (sift depends on these)

- `agx --export json <session>`: schema `{totals, steps, annotations?}`. Renaming or removing a field is breaking: bump the minor version and update the compatibility table in README.
- `agx --jump-to <step> <session>`: 0-indexed step in the full session (same numbering as `--export json`). Under a slice/filter it lands on the next visible step; past the end it clamps.
- agx is a producer only: it never spawns sift, reads `.sift/`, or requires a sibling at build time. Don't add regex-authoring (rgx) or write-review (sift) features. See `docs/suite-conventions.md` §6.

## Rules

- Default rustfmt. Every `#[allow]` carries a comment saying why.
- MSRV 1.88 (CI `msrv` job).
- Fixtures are synthetic only (`assets/sample_*`): fake UUIDs, no personal data. Never commit real session files.
- No hosted components (web UI, sync, telemetry). Heavy deps go behind an off-by-default feature.
