# Changelog

All notable changes to this project will be documented in this file.

## [0.2.7] - 2026-12-10

### Bug Fixes

- Review and tech-debt sweep (pricing, claims, cli, tui, parsers) ([#26](https://github.com/brevity1swos/agx/pull/26))
## Summary
  Four rounds of repository review and tech-debt scanning. Each round's
  fixes were reviewed again for regressions until the non-claims areas
  came back clean. Every fix has a regression test.

  **Costs and parsing**
  - Fixed the Sonnet 5.5 cache-read price ($0.20 → $0.10) and added Fable
  5.2, Mythos 5.2 and Mythos 5. Every Anthropic row was checked against
  the live pricing page on 2026-12-04.
  - Gemini now counts thinking and tool-use prompt tokens. LangChain reads
  content-block lists and falls back from an empty `token_usage`. Vercel
  picks its cache convention from the root model.
  - Files that start with a UTF-8 BOM now load. `--after`/`--before` keep
  steps that have no timestamp.

  **Claim checker** (`agx subagents`, `--notify-on-claims`)
  - Catches crashed `cargo test` binaries. Parses `pytest -q` and nextest
  output.
  - Ordinary phrasings no longer hide a claim. Commands that run no tests
  (`--no-run`, `--list`, `--collect-only`, `--help`) are ignored.
  - A later test command whose output can't be read makes the verdict
  `unverified` instead of falling back to an earlier pass.
  - A table test pins every phrasing raised during review.

  **CLI and TUI**
  - Session flags given with a subcommand are now an error; they used to
  be silently ignored. `--no-cost` stays global.
  - Print modes without a session path now error instead of opening the
  picker on stdout.
  - The TUI won't start without a terminal on stdout. A piped
  `--debug-unknowns` prints its report and exits 0.
  - Session text printed by `--diff` and corpus output is sanitized, so it
  can't carry terminal escapes.
  - `--jump-to N` now counts the step numbers that `--export json` and
  `--scan-pii` print, mapped through any slice or filter. Before, it
  counted visible rows.
  - Help overlay scrolls; Ctrl+C quits or cancels a prompt; keys pressed
  during a replay are dropped; stale notes are reported correctly.

  **Other**
  - Exports drop notes that point past the last step. The PII scan no
  longer reports package versions as emails, and handles punycode domains.
  - `agx subagents` shows subagents whose spawn link loops. A child of an
  unlinked subagent keeps its link.
  - Replay flags truncation only when bytes were dropped, and skips a
  second process-group kill after a timeout.
  - Docs: wasm `load()` throws on wasm32 and the README now says so; the
  Python corpus example handles error entries; `agx-mcp` no longer uses
  the nonexistent `CLAUDE_SESSION_FILE`; `CLAUDE.md` is updated.
  - Debt: lockfile refreshed within semver and MSRV, which clears the
  `lru`, `number_prefix` and yanked `pin-project-lite` audit warnings.
  Clippy pedantic machine-applicable fixes applied.

  ## Behavior changes worth a release note
  - Top-level session flags combined with a subcommand now exit 2.
  - `--jump-to` counts original step indices, as `--export json` and
  `--scan-pii` number them. A slice or filter maps it to the first visible
  step at or after N.
  - `semantic::rank` and other agx-core signatures are unchanged in this
  PR. New public module: `agx_core::text` (`printable`).

  ## Not in this PR
  - `docs/suite-conventions.md`: its `--jump-to <session>:<step>` form and
  the `R` regex-lens key don't match the code. The file must stay
  identical across rgx, agx and sift, so this needs a cross-repo change.
  - wasm32 `load()` needs bytes-based parser entry points.
  - `go test` output isn't parsed yet.

  ## Test plan
  - [x] `cargo test` and `clippy -D warnings` with default features,
  `otel-proto`, `notifications` and `embedding-search`
  - [x] clippy on `agx-py`/`agx-wasm`, `cargo fmt --check`, `cargo doc`
  with warnings as errors, `cargo +1.88 check`, `cargo audit` (0
  vulnerabilities)
  - [x] Reviewers' synthetic repros rerun end to end against the built
  binary
  - [x] Merges cleanly with current `main` ([#25](https://github.com/brevity1swos/agx/pull/25))

  🤖 Generated with [Claude Code](https://claude.com/claude-code)

  ---------

### Miscellaneous

- Ship license texts in agx-core and agx-mcp ([#27](https://github.com/brevity1swos/agx/pull/27))
## Summary
  `cargo package` only includes files from the crate's own directory, so
  `agx-core` and `agx-mcp` went to crates.io without the root
  `LICENSE-MIT` / `LICENSE-APACHE` texts. This adds a symlink to both root
  files in each crate; cargo follows the links and packages the real
  contents. `agx-tui` is the root package and already ships them. `agx-py`
  and `agx-wasm` aren't published to crates.io and are unchanged.

  Publishing runs on Linux via release-plz. On a Windows checkout without
  symlink support the links become small text files, which doesn't affect
  builds or tests.

  ## Test plan
  - [x] `cargo package --list -p agx-core` / `-p agx-mcp` list both files
  (none before)
  - [x] Extracted `agx-core-0.5.0.crate`: both are regular files with the
  full text

  🤖 Generated with [Claude Code](https://claude.com/claude-code)


## [0.2.6] - 2026-12-02

### Bug Fixes

- Project review sweep (parsers, redaction, replay, cli, mcp) ([#21](https://github.com/brevity1swos/agx/pull/21))


## [0.2.5] - 2026-11-10

### Miscellaneous

- Updated the following local packages: agx-core


## [0.2.4] - 2026-11-07

### Miscellaneous

- Updated the following local packages: agx-core


## [0.2.3] - 2026-11-05

### Miscellaneous

- Updated the following local packages: agx-core


## [0.2.2] - 2026-10-27

### Bug Fixes

- *(mcp)* Recover from poisoned step cache mutex instead of panicking
A panic while holding the cache lock poisoned it, after which every
  tool call crashed the server via expect(). Recover the inner value at
  both lock sites.
- *(mcp)* Reply to null-id requests and reject malformed ones
serde collapsed an explicit "id": null into None, so such requests
  were treated as notifications and never answered. Inspect the raw
  object instead: only an absent id is a notification. Valid JSON that
  is not a well-formed request (non-object, missing method, wrong
  jsonrpc version, bad id type) now gets -32600 instead of -32700.
- *(mcp)* Answer ping with an empty result
MCP requires servers to respond to ping with {}; we returned -32601,
  which hosts can read as a dead server.
- *(mcp)* Follow mcp error shape for tool calls
Unknown tool names and invalid arguments are now -32602 and are
  checked before the session file is loaded. Failures while running a
  valid call are returned as a successful result with isError: true
  and the message as text content, instead of a -32603 RPC error the
  model never sees.

### Build

- Raise msrv to 1.88
The declared 1.85 was already false: ratatui 0.30 needs 1.86, and darling, time and ort (embedding-search) need 1.88. Users on older toolchains got dependency build errors instead of a clear rust-version message. The workspace checks clean on 1.88 with every feature.


## [0.2.1] - 2026-06-19

### Refactoring

- *(mcp)* Use const-initialized Mutex for the step cache

