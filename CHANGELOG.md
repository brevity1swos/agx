# Changelog

All notable changes to agx are documented here. Format follows [Keep a Changelog](https://keepachangelog.com/).

Stability commitments — which fields, flags, and APIs will or won't change across versions — live in [`docs/stability.md`](docs/stability.md).

## [Unreleased]

## [0.4.2] - 2026-12-10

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
- *(deps)* Bump serde_json to 1.0.157 for security advisories ([#29](https://github.com/brevity1swos/agx/pull/29))
Lockfile-only update.

  - `serde_json` 1.0.154 → 1.0.157: fixes RUSTSEC-2026-0650 (stack
  overflow parsing a `Value` from untrusted input), RUSTSEC-2026-0649
  (`RawValue` from a map skips JSON validation) and RUSTSEC-2026-0659
  (non-UTF-8 error message for a `bool` map key). agx and agx-mcp parse
  session files they did not write, so a crafted file could crash them.
  - `serde` / `serde_core` / `serde_derive` 1.0.229 → 1.0.230: 1.0.229 was
  yanked.

  These advisories fail `cargo audit` on the release PR ([#28](https://github.com/brevity1swos/agx/pull/28)); merging
  this lets release-plz refresh it so the release ships the fixed
  versions.

### Documentation

- Describe current otel span building and fork detection ([#24](https://github.com/brevity1swos/agx/pull/24))
## Summary
  Updates two `CLAUDE.md` bullets to match the code after #21.

  - **OTel GenAI:** both decoders reduce spans to `SpanData` and share
  `otel_json::build_steps`; the old `append_span` reference is gone.
  Documents that agent-level spans are dropped when LLM spans exist,
  replayed prompts are skipped, usage from tool-call-only chat spans is
  held until the next step without usage, and prompts and completions take
  the span's start and end times.
  - **Fork detection:** tool-result entries and blocks continuing the same
  `message.id` are not counted as children, so parallel tool calls no
  longer look like forks. A thinking-only first block passes the flag to
  the response's next step.

  ## Test plan
  - [x] Checked against `crates/agx-core/src/otel_json.rs` and
  `timeline.rs`
  - [x] Docs only

  🤖 Generated with [Claude Code](https://claude.com/claude-code)
- *(conventions)* Mark the sift export schema experimental ([#25](https://github.com/brevity1swos/agx/pull/25))
## Summary
  Keeps agx's copy of `docs/suite-conventions.md` in sync with
  brevity1swos/sift#7, which drops the `sift export --format json`
  stability commitment under its kill criterion: no consumer shipped
  within six months. Docs only. Merge after sift#7.

  🤖 Generated with [Claude Code](https://claude.com/claude-code)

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


## [0.4.1] - 2026-12-02

### Bug Fixes

- Macos-15 wheel runner and url security bump ([#20](https://github.com/brevity1swos/agx/pull/20))
Fixes two CI problems.

  - **The PyPI pipeline could never publish.** GitHub retired the
  `macos-14` runner image ("The configuration 'macos-14-arm64-us-default'
  is not supported"). The `macos-arm64` wheel job was cancelled within a
  second of starting, so the publish job was skipped on the
  agx-core-v0.4.1 release. It now runs on `macos-15`, which is also Apple
  Silicon.
  - **The weekly audit was failing.** `url` 2.5.8 has RUSTSEC-2026-0592
  (stack overflow in `Url::origin()`). Only the optional
  `embedding-search` feature pulls it in (fastembed → hf-hub → reqwest),
  so default builds weren't affected. It's bumped to the fixed 2.5.9,
  which keeps the same Rust 1.63 floor.

  ## Test plan

  - [x] `cargo audit`: no vulnerabilities, only unmaintained-crate
  warnings
  - [x] `cargo clippy --workspace --all-targets --features
  embedding-search -- -D warnings`
  - [ ] CI on this PR
  - [ ] After merge: `workflow_dispatch` of `python-wheels` on main to
  confirm the macOS wheel builds

  🤖 Generated with [Claude Code](https://claude.com/claude-code)

  ---------
- Project review sweep (parsers, redaction, replay, cli, mcp) ([#21](https://github.com/brevity1swos/agx/pull/21))

### Miscellaneous

- Add MIT and Apache-2.0 license texts ([#23](https://github.com/brevity1swos/agx/pull/23))
## Summary
  - Adds `LICENSE-MIT` and `LICENSE-APACHE`. The README and every crate's
  `Cargo.toml` declare `MIT OR Apache-2.0`, but the repo had no license
  files, so the README's license badge pointed at nothing.
  - Both are the standard texts, with the copyright held by "agx
  contributors".

  ## Test plan
  - [x] Texts match the standard MIT and Apache-2.0 licenses
  - [x] No code changes

  🤖 Generated with [Claude Code](https://claude.com/claude-code)


## [0.4.0] - 2026-11-10

### Documentation

- *(notify)* Backtick the verdict placeholder so rustdoc accepts it

### Features

- *(live)* Alert when a subagent's tests-pass hand-back isn't backed
`agx --live --notify-on-claims` rechecks hand-backs every 2s. A new
  report whose claim check is anything but supported shows in the status
  bar, and as a desktop notification on builds with the notifications
  feature. Reports already in the session at launch don't alert, and
  nested subagents are covered because every transcript's hand-backs are
  counted, not just the session's.


## [0.3.4] - 2026-11-10

### Bug Fixes

- *(deps)* Bump openssl to 0.10.82 for RUSTSEC-2026-0463
openssl 0.10.77 has an out-of-bounds write in aes::unwrap_key. It only
  enters through the optional embedding-search feature (fastembed's
  native-tls stack), so default builds were not affected.


## [0.3.3] - 2026-11-07

### Bug Fixes

- *(subagents)* Don't count empty or filtered test runs as backing a claim
A last run of "0 passed; 0 failed" (a test-name filter with a typo)
  passed vacuously and marked "all tests pass" as supported. A run
  narrowed to one test by name did the same for a claim about the whole
  suite. Both now read unverified. TestRun records the name filter
  (cargo, nextest -E, pytest -k / node ids, go -run, jest/vitest -t) and
  the text output shows it; package and path selection are not filters.

  Checked against every local session with subagents: no verdict changed.


## [0.3.2] - 2026-11-05

### Documentation

- *(subagents)* Document agx subagents in the guide, skill and readme
agx subagents shipped in 0.3.1 but no doc mentioned it. Add a guide
  section with the JSON fields and claim-check verdicts, a skill recipe
  (and a description trigger so the skill loads for subagent questions),
  and a readme tooling bullet.

## [0.3.1] - 2026-11-05

### Bug Fixes

- *(subagents)* Strip control and bidi characters from printed fields
Reports, descriptions, agent ids and branch names come from session
  files, which quote raw tool output. Printed as-is, an ESC sequence in a
  report could retitle or clear the user's terminal, and a bidi override
  could reorder what is shown. Text output now replaces both with U+FFFD.
  The --json output was already safe; serde escapes control characters.
- *(summary)* Strip control and bidi characters from printed labels
--summary printed step labels and model names straight from the session
  file, so an ESC sequence quoted from tool output reached the terminal.
  Route both through the printable() helper the subagents output uses.

### Documentation

- *(conventions)* Resync with sift and fix the version contract
The agx copy had fallen behind sift's (sift's phase 1.7 publish surface
  and the closed retrofit items were missing). Take sift's copy, state
  that --version prints `agx X.Y.Z` as it actually does, and record agx
  doctor as shipped. Both copies are now byte-identical.
- *(readme)* Stop advertising unpublished python and wasm packages
agx-py is not on PyPI and agx-wasm is not on npm: the agx-core-v0.3.0
  publish runs failed (PyPI has no trusted publisher registered, npm
  needs a first manual publish). Point at build-from-source until the
  packages exist.
- *(conventions)* Match the rgx cli contract to its real flags
rgx takes the pattern positionally and has no --pattern flag; --test
  loads TOML test suites, so input text goes through --text.
- *(agent-guide)* Match the 0.3 cli and install paths
The guide still described v0.1: `--version` with a feature suffix it no
  longer prints, a corpus --jsonl shape with totals/tool_stats instead of
  the flat fields, `cargo install --path .` and a `--features mcp` build
  for agx-mcp, and an MCP tool list without agx_list_annotations.
- *(skills)* Package the agent guide as an installable agx skill
skills/agx/SKILL.md condenses docs/agent-guide.md into the SKILL.md
  format that Claude Code and other agents load from a skills directory,
  so an assistant reaches for agx when asked what a session did or cost.
  Every recipe was run against agx 0.3.0. It covers released commands
  only; `agx subagents` joins once it ships. The guide links to it.

### Features

- *(subagents)* Show the subagent tree of a claude code session
Claude Code keeps each subagent's transcript in
  <session>/subagents/agent-<id>.jsonl, not in the parent file, so agx
  never saw delegated work. `agx subagents <session>` loads those
  transcripts and links each one to the step that spawned it (via the
  meta.json toolUseId, searched across the parent and every subagent so
  nested delegation resolves) and to the report it handed back.

  Reports arrive as a peer `attachment` when the spawner is busy and as an
  isMeta `user` entry when it is idle; the queue-operation copy in between
  is skipped. Older versions (2.1.284) carry only `body`, so the report is
  cut out after the harness preamble. A missing sidecar leaves a subagent
  unlinked and an unparseable transcript records a load error; neither
  fails the tree. `--json` emits the same tree.
- *(subagents)* Check hand-back test claims against the transcript
A subagent's report says "tests pass"; its transcript shows what it ran.
  `agx subagents` now compares the two for the final report: supported,
  contradicted (last run failed), stale (code edited after the last run),
  or unverified (no test run in the transcript). It also notes a test
  count that differs from the run's and later test commands whose output
  had no summary.

  Evidence is the runner's summary line, never is_error: piping through
  `tail` hides the exit code, so failing runs record as successful calls.
  Cargo, pytest, jest and vitest summaries are parsed, including counts
  added by `sort | uniq -c`. Only shell results count as runs, a runner
  must start a command segment (not appear in a PR body), and edits to
  doc files don't make a run stale. Bash-made edits are not detected.

### Ci

- *(wasm)* Publish to npm with trusted publishing instead of a token
npm trusted publishing (OIDC) removes the NPM_TOKEN secret and attaches provenance automatically. Needs Node >= 22.14 and npm >= 11.5.1, so the publish job moves to Node 22 and installs npm 11.21.0. The package has to exist on npm before a trusted publisher can be configured, so the first version is published by hand.


## [0.3.0] - 2026-10-27

### Bug Fixes

- *(corpus)* Attribute per-model usage per step, not per session
Multi-model sessions credited their full token and cost totals to every model, so per_model sums exceeded the corpus totals. ParsedSession now carries a per-model split computed from the steps that carry each model.
- *(corpus)* Stop descending into symlinked directories
path.is_dir() follows symlinks, so a link loop fanned out up to max_depth. DirEntry::file_type does not follow links; symlinked files are still collected.
- *(annotations)* Use a per-process temp file for atomic saves
Two agx instances saving the same session shared one .tmp file and could publish interleaved JSON, which load_for then treats as empty.
- *(cli)* Reject flag combinations that were silently ignored
--diff overrode --export/--summary, --scan-pii overrode --export, --live did nothing outside the tui, and --export overrode --summary. These now fail at parse time. Drops the --scan-pii doc claim of JSON output, which was never implemented.
- *(slice)* Keep annotations and live reload aligned with sliced views
Annotations are keyed by original step index, but slicing renumbered steps first, so sliced exports and the tui showed notes on the wrong steps and saved new ones under the wrong index. slice_steps_indexed returns the original indices; exports and the tui re-key notes through it, and the tui makes notes read-only while sliced. Replay logs use the original index too.

  --live reloads now re-apply the slice instead of swapping in the full session, and --diff slices both sessions.
- *(slice)* Reject bare-integer durations that overflow u64
The bare-integer branch multiplied unchecked: a panic in debug and a silently wrong filter in release.
- *(export)* Redact every serialized field and fence md details safely
--redact only masked label and detail, so tool_name, model, tool_call_id and annotation text leaked into json and trajectory exports. Markdown now picks a fence longer than any backtick run in the detail so tool output can't close it early.
- *(replay)* Detach child stdin from the tui terminal
- *(replay)* Stop waiting on pipes held by background grandchildren
After the shell exits, give the readers a short grace, then kill the
  process group and collect output with a bounded wait so a command
  like `sleep 30 &` no longer freezes the tui.
- *(tui)* Keep selection valid when live reload grows from or to empty
- *(tui)* Restore terminal when entering the alt screen fails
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
- *(session)* Dedupe usage across content-block entries sharing message id
Claude Code writes one JSONL line per content block and each line
  repeats the full message.usage, so per-entry attachment multiplied
  token and cost totals. Attach usage + model only on the first entry
  per message.id; entries without an id keep per-entry behavior.
- *(timeline)* Skip zero-count failed and null error fields in heuristic
" failed" matched test summaries like "5 passed; 0 failed", and the
  "error" key indicator fired on {"error": null} / false / "". Check the
  preceding count and the key's value before flagging a tool result.
- *(timeline)* Validate timestamp fields and apply utc offsets
Malformed dates (month 0/13, day 0, Feb 30, negative year) underflowed
  the u64 days_from_civil math and produced garbage timestamps. Validate
  each field, compute in i64, and return None for pre-epoch instants.
  Numeric offsets like +09:00 are now applied instead of ignored.
- *(langchain)* Pair tool runs with pending tool_use steps
Tool runs only checked steps.last() for a same-name tool_use, so
  parallel calls duplicated tool_use steps, and the tool_result used the
  run id instead of the LLM tool_calls[].id. Track unclosed chat_model
  tool_uses, match by recorded tool_call_id or FIFO by name, and reuse
  the matched use's id on the result.
- *(langchain)* Accept null for string and list run fields
LangSmith exports write explicit null for empty child_runs / names,
  which #[serde(default)] alone rejects. Add a shared null_as_default
  deserialize helper and apply it to Run's String / Vec fields.
- *(generic)* Accept null tool_calls and object-valued arguments
OpenAI SDK dumps write "tool_calls": null on plain replies, and some
  OpenAI-compatible exporters store function.arguments as a parsed object
  instead of a JSON string. Both previously failed the whole parse.
- *(otel)* Accept numeric or null startTimeUnixNano
OTLP-JSON specifies nano timestamps as strings, but several exporters
  emit plain JSON numbers, which failed the whole parse. Accept string,
  number, or null, and tolerate null span / attribute lists.
- *(vercel-ai)* Read v5 input and output tool fields
AI SDK v5 renamed toolCalls[].args to input and toolResults[].result
  to output, so v5 traces rendered empty tool inputs and results. Fall
  back to the v5 names when the v4 ones are absent.
- *(otel)* Skip prompt history replayed in later chat spans
Instrumentation that records the full conversation in gen_ai.prompt.N
  re-emitted every earlier turn on each chat span. Skip the leading
  prompts that match the text turns already on the timeline, deriving the
  history from emitted steps so the binary OTLP path benefits too.
- *(format)* Sniff utf-8 on a prefix before routing to otel proto
A single invalid byte anywhere in a text session sent the whole file to
  the protobuf parser. Decide text vs binary on the first 8 KiB, tolerating
  a multibyte char cut by the window, then detect on a lossy view.
- *(session)* Decode jsonl lines lossily instead of failing on bad utf-8
- *(ci)* Release python and wasm bindings on agx-core tags
Both workflows triggered on v* tags, but release-plz pushes per-crate tags (agx-core-v0.2.1), so neither ever ran and nothing reached PyPI or npm.

  - trigger on agx-core-v* and stamp the bindings version from that tag, so agx-py and agx-wasm version in lockstep with agx-core
  - publish to PyPI as agx-py (the bare agx name belongs to an unrelated project); the import name stays agx
  - switch PyPI publishing to trusted publishing and npm to --provenance
  - install wasm-pack with taiki-e/install-action instead of curl | sh
  - collapse the four wheel jobs into one matrix and pin every action
  - bump agx-py and agx-wasm to 0.2.1 to match agx-core
- *(cost)* Correct pricing and token counts for current sessions
Cost estimates were missing or wrong for nearly every real session:

  - pricing rows were unverified estimates; Opus 4.6/4.8 were priced at $15/$75 instead of $5/$25, and no current model (claude-opus-5-5, claude-sonnet-5-5, gpt-5.4, gemini-3-flash-preview, ...) was listed. Rows are now verified against the providers' pricing pages (2026-10-27), Gemini names use dots as sessions record them, and long-prompt tiers (Haiku 5.5, Gemini 2.5 Pro, GPT-5.4+) are priced via LongContextTier
  - Claude Code writes 1-hour-TTL cache entries, which bill at 2x input, not the 5-minute 1.25x. Step gains an optional cache_create_1h (the 1-hour share of cache_create) and pricing a 1-hour write rate. Reproduces Claude Code's own recorded cost for a real session to the cent
  - OpenAI and Gemini report prompt counts that include cached tokens, so cached input was billed twice. Usage::from_cache_inclusive stores uncached input, matching the Anthropic convention tokens_in already documented
  - real Codex rollouts carry the model on turn_context and usage on token_count events, neither of which was read, so every Codex session had no tokens or model. Usage is now taken from total_token_usage deltas (token_count repeats)
  - real Gemini CLI sessions write a tokens object instead of usageMetadata, so they had no tokens either; thoughts bill as output
- Point feature rebuild hints at the agx-tui crate
The hints said cargo install agx --features ..., but the crates.io crate named agx is an unrelated project; agx is published as agx-tui.
- *(debug-unknowns)* Stop reporting known metadata entries
Current Claude Code sessions write many metadata entries (ai-title, attachment, api-request, file-history-*, ...) that agx skips on purpose; reporting them buried real drift. Content items are now scanned only on user/assistant entries, since metadata entries embed whole request copies. Codex reasoning items and Gemini info messages are known too. Codex custom_tool_call / local_shell_call stay reported as real coverage gaps.

### Documentation

- Sync claude.md architecture tree with the workspace layout
Parsers and core modules moved to crates/agx-core/src; the tree still listed them under src/ and omitted agx-mcp, agx-py, agx-wasm and replay.rs. Also documents prefix-based UTF-8 sniffing in format detection.
- Refresh jump-to contract, token convention and test count
--jump-to shipped as <step> <session>, not the planned <session>:<step>. Documents the uncached-input token convention and the pricing-row fields.

### Miscellaneous

- Add launch/ promotion folder
Promotion plan + per-channel drafts (Show HN, Lobste.rs, Terminal Trove, MCP
  registries, Twitter/X) mirroring the rxray launch template, tailored to agx:
  zero-instrumentation multi-CLI parsing + the agx-mcp self-introspection angle.
  awesome-ratatui already merged; awesome-rust deferred until the >50star/>2000dl bar.
- Add launch preview.png and mark pre-launch items done
1400x800 still cropped from the demo (3-pane timeline + token/cost detail) for
  the Terminal Trove image field. Repo homepage set to docs.rs/agx-core. Launch
  docs updated to reflect both done.

### Style

- *(pii)* Collapse nested jwt match into a let chain
Raising rust-version to 1.88 lets clippy's collapsible_if suggest let chains, which made -D warnings fail.

### Build

- *(deps)* Bump deps with open rustsec advisories
Updates crossbeam-epoch, h2, rustls, rustls-webpki, webpki-roots, webpki-root-certs and notify-rust (drops quick-xml 0.37) within semver, and pyo3 0.26 -> 0.29 for agx-py. cargo audit now reports no vulnerabilities.
- Raise msrv to 1.88
The declared 1.85 was already false: ratatui 0.30 needs 1.86, and darling, time and ort (embedding-search) need 1.88. Users on older toolchains got dependency build errors instead of a clear rust-version message. The workspace checks clean on 1.88 with every feature.

### Ci

- Add msrv, wasm32 and embedding-search jobs
msrv checks the workspace on 1.88 with every feature. wasm checks agx-wasm for wasm32-unknown-unknown, since --workspace only builds it for the host. embedding-search was never compiled in ci; it runs clippy only, because the semantic tests would download a ~90MB model each run.

  Also pins every action to a commit sha, sets a read-only token, drops checkout credentials, and cancels superseded pr runs.
- Run cargo audit on lockfile changes and weekly
Advisories accumulated unnoticed because nothing ran cargo audit. The weekly schedule catches advisories published against an unchanged lockfile.
- *(release)* Serialize release-plz runs and pin actions
Back-to-back pushes to main could run release-plz concurrently and race on the release pr or tags.


## [0.2.1] - 2026-06-19

### Bug Fixes

- *(pricing)* Add claude-opus-4-8 rate
agx_session_summary reported cost_usd:null for the current flagship model
  because it was missing from the exact-match pricing table.

### Documentation

- Sync docs with shipped workspace layout and 8-format support
Correct stale references left over from the workspace split and the
  format-parser expansion:

  - src/ paths → crates/agx-core/src/ (parsers now live in agx-core)
  - format count 5 → 8 (adds LangChain/LangSmith, Vercel AI SDK, and
    OTel binary protobuf)
  - corrected agx-mcp tool names in CHANGELOG (agx_session_summary,
    agx_recent_errors, agx_tool_distribution, agx_scan_pii, agx_search)
  - expanded keybinding reference and dep-discipline wording

  No code changes. Plain docs: prefix keeps release-plz's release_commits
  filter from firing.

### Refactoring

- *(pii)* Inline single-use snippet_around helper
The helper was just text[start..end].to_string(); its doc promised
  caller-side wrapping/truncation that never materialized. Inline at both
  call sites and drop the indirection.
- *(corpus)* Extract rate() helper for trajectory stats
Consolidates three identical count-as-f64 / session_count blocks and their
  three separate cast_precision_loss allows into one private helper. Callers
  early-return on an empty corpus, so total is always >= 1.
- *(mcp)* Use const-initialized Mutex for the step cache


## [0.2.0] - 2026-05-23

The substance release. Adds two more agent-trace formats (LangChain, Vercel AI SDK), full OpenTelemetry GenAI support, fork / branch detection, jump-to-step launch positioning, desktop notifications for live mode, trajectory export for RL training data, corpus-level distributional stats, PII / credential scanning, an experimental shell-replay subsystem with triple-gate safety, a workspace split with publish-ready Python (PyPI) / WASM (npm) bindings, formal stability commitments, an MCP server for agent self-introspection, and an `agx doctor` health-check subcommand.

The published crate is **`agx-tui`** — the `agx` name on crates.io was claimed by an unrelated project before this one existed. The installed binary remains `agx`:

```
cargo install agx-tui && agx --help
```

### Added — Format Support

- **OpenTelemetry GenAI (JSON)** — any OTLP-JSON traces export with `resourceSpans` + `gen_ai.*` attributes. Detection by content, no file-extension sniffing.
- **OpenTelemetry GenAI (binary protobuf)** — `.pb` / `.otlp` exports from `opentelemetry-collector` or OTLP/HTTP endpoints. Feature-gated behind `otel-proto` (`prost` adds ~500KB).
- **LangChain / LangSmith** — run-tree export from `LangSmith → Export run` or any LangChain tracer. Walks the `chain` / `chat_model` / `tool` tree and flattens by `start_time`.
- **Vercel AI SDK** — `generateText` / `streamText` result objects with camelCase fields (`toolCallId`, `toolName`, `args`) and per-step `usage` from `steps[]`.

### Added — Phase 5: Branch / Replay / MCP

- **Phase 5.1** — Claude Code branch / fork detection. `Step.is_fork_root` set on entries that share a `parentUuid`. New `b` TUI overlay; status-bar `[forks: N · b]` count when present. `fork_root_indices` / `fork_root_count` exposed for corpus consumers.
- **Phase 5.3** — `--notify-on-error` / `--notify-on-idle <DURATION>` flags for `--live` mode. Opt-in feature `notifications` (notify-rust). Default build unchanged at 2.6MB; OS notification failures never crash the TUI.
- **Phase 5.4 (experimental)** — `--experimental-replay` + `--allow-shell-replay` enable a shell-backend replay path on `tool_use` steps. Three independent gates must all pass before any execution: launch-flag intent announcement, tool-kind allow, and per-invocation `y` confirm. Every attempt appends one JSON line to `<session>.replay.log` next to the session; the original session is never touched. Bounded execution — 4 MiB per-stream output cap and 30 s wall-clock deadline — surfaced in the TUI status bar so a timed-out or truncated run is visually distinct from a normal completion.
- **Phase 5.5** — `--jump-to <STEP>` launches the TUI pre-positioned at a 0-indexed step. Clamps to the visible range. Public contract for sift's Timeline-jump integration per `docs/suite-conventions.md` §5.

### Added — Phase 6: Trajectory Export & Eval-Harness Integration

- **Phase 6.1** — `--export trajectory-openai` writes one JSONL line per session in OpenAI fine-tuning shape. `--redact <NEEDLE>` literal-substring mask applies uniformly to markdown / HTML / JSON / trajectory exports — redaction happens at the step layer, so every export format sees the same masked slice. `Step.tool_call_id` field added to the shared model for tool_use ↔ tool_result pairing without regex-extracting IDs.
- **Phase 6.2** — `agx corpus --trajectory-stats` emits min / p50 / p90 / p99 / max / mean / total distributional breakdowns plus branch / annotation / error rates. `--sample N` keeps the N most-recent sessions after filter. `ParsedSession.fork_root_count` added; surfaced in `--jsonl` output.
- **Phase 6.3** — [`docs/eval-integration.md`](docs/eval-integration.md) documents the stable JSON schema, anonymization checklist, and adapter recipes for inspect-ai, lm-eval-harness, and custom Python pipelines.
- **Phase 6.4** — `agx --scan-pii <session>` heuristic scanner. Catches AWS / Stripe / GitHub / OpenAI / Anthropic keys, JWT tokens, SSH private-key PEM headers, emails, IPv4. Read-only by design — pair with `--redact` to scrub.

### Added — Phase 7: Library Mode

- **Phase 7.1** — Workspace split. `crates/agx-core/` is the pure, TUI-free library (parsers, timeline, corpus, pricing, annotations, PII, semantic, notify, export). Top-level `agx-tui` keeps the TUI + clap + arboard dependencies. `agx-core` is publishable to crates.io independently for Python / WASM / eval-harness consumers.
- **Phase 7.2** — `crates/agx-py/` PyO3 Python bindings scaffold. `agx.load(path)`, `agx.load_corpus(dir)`, `agx.scan_pii(text)`. Builds via `maturin`; abi3-py310 means one wheel per platform across all Python ≥ 3.10.
- **Phase 7.3** — `crates/agx-wasm/` wasm-bindgen bindings scaffold. `load(filename, bytes)`, `scan_pii(text)`, `version()`. Builds via `wasm-pack` for browsers / Node / Deno; bytes-in API so the JS side owns I/O.
- **Phase 7.4** — [`docs/stability.md`](docs/stability.md) formalizes the SemVer and schema-stability commitments. `Format` and `StepKind` enums marked `#[non_exhaustive]` so external consumers handle future variant additions without breaking.
- **Phase 7.4b** — Wheel / WASM publishing workflows (`.github/workflows/python-wheels.yml`, `wasm-packages.yml`) — tag-triggered.

### Added — Tooling & Suite Integration

- **`agx-mcp`** — Model Context Protocol server exposing `agx_session_summary`, `agx_recent_errors`, `agx_tool_distribution`, `agx_scan_pii`, `agx_search`, and `agx_list_annotations` so AI agents can introspect their own running session. See [`docs/mcp-integration.md`](docs/mcp-integration.md) for the typed tool surface.
- **`agx doctor`** — stepwise-suite health check subcommand. Reports installed siblings (rgx, sift), their versions, and the agx side of the shared CLI grammar.
- **`docs/agent-guide.md`** — natural-language cookbook for AI coding assistants operating agx on a user's behalf.
- **`docs/suite-conventions.md`** — shared CLI grammar / TUI keybindings / color palette / integration contracts for the stepwise suite. Maintained verbatim against the copies in rgx and sift.

### Changed — Replay hardening (post-Phase 5.4)

- Cancel-on-non-confirm: pressing Esc or any non-`y` key after the `R` prompt now cancels cleanly instead of leaving a primed confirm.
- Empty-command refusal: the classifier returns `NotReplayable` for both extract-failed and extract-returned-empty paths, so a malformed step can't spawn `/bin/sh -c ""`.
- 4 MiB per-stream output cap with reader threads that keep draining past the cap (so a child that ignores SIGPIPE on a full pipe buffer can't deadlock).
- 30 s wall-clock deadline via `try_wait` polled every 50 ms; over-deadline children are killed and reaped with `timed_out` set.
- New `timed_out`, `stdout_truncated`, `stderr_truncated` flags on `ReplayOutput` and on each sidecar log entry — schema-additive so old consumers that ignore unknown fields keep working.

### Infrastructure

- Crate published to crates.io as `agx-tui`; the binary, the internal lib (`use agx::…`), and the brand all remain `agx`.
- `src/lib.rs` is a thin re-export shim — every `agx::X` from earlier versions resolves after the workspace split.
- `corpus::run` gained a `TuiLauncher` callback parameter so `agx-core` stays TUI-free.
- `Step.is_fork_root` and `Step.tool_call_id` added to the shared model (serde-defaulted; non-Claude-Code parsers leave them false / `None`).
- Criterion bench suite (`benches/agx_bench.rs`) builds against `agx-core` directly so the Phase 3.2 perf pipeline survives the workspace split.
- `release-plz` + `cliff` + a stable CI workflow wired up so subsequent releases follow conventional-commit-driven version bumps.

### Deferred

- Phase 5.2 — MCP-aware rendering. Ecosystem-gated; lands once MCP tool-call metadata stabilizes across agent CLIs.
- Phase 6.1 long-tail trajectory formats — `trajectory-hermes`, `trajectory-dpo`, `trajectory-sft`. `trajectory-openai` shipped; the rest pending demand signal.

## [0.1.0] - 2026-04-12

First release. A step-through debugger for AI agent execution traces — *just another gdb, but for your agent.*

### Format Support
- Claude Code session JSONL parser with graceful unknown-type handling
- Codex CLI session JSONL parser (response_item + function_call pairing)
- Gemini CLI single-JSON parser (atomic toolCall splitting)
- Generic conversation JSON parser (OpenAI/Anthropic SDK/Vercel AI SDK/LangChain)
- Auto-detection of session format by content sniffing (no flags needed)
- Multi-session browser — launch with no args to scan ~/.claude, ~/.codex, ~/.gemini

### Debugger Features
- Three-pane TUI layout: timeline / conversation view / detail (Tab toggles 2-pane)
- Bidirectional tool_use ↔ tool_result pairing with originating call input visible
- Alternating step colors for visual clarity between adjacent tool calls
- Batch/fork visualization — ║ markers for parallel tool dispatches
- Tool error detection — heuristic-based red highlighting across all formats
- Heatmap mode (h) — color-coded tool-call density with 5-level gradient
- Time-travel scrubbing bar with position indicator
- Latency annotations — per-step duration computed from timestamps

### Navigation & Workflow
- Jump to step (:N command mode)
- Filter by tool name / step kind (f) — case-insensitive substring match
- Content search with match highlighting (/) and n/N navigation with wrap
- Bookmarks (m\<char\> / '\<char\>) — survive filter cycles, report hidden-by-filter
- Mouse support — click-to-select on timeline, scroll wheel navigation
- Vim-style count prefixes (3j, 5k, 42G, 2d, 7n, ...)
- Clipboard copy (y) — copies current step detail to system clipboard

### Analysis
- Tool usage statistics overlay (s) — per-tool counts, error rates, sorted by frequency
- Session comparison (--diff) — cross-format text summary of tool usage and errors

### Modes
- Live attach (--live) — watches session file and auto-refreshes on changes
- Non-interactive --summary mode for scripts and CI
- Help overlay (? / F1) with keybinding reference and color legend
- Shell completions (--completions bash/zsh/fish)

### Quality
- 116 unit tests
- Clippy strict + pedantic clean (zero warnings)
- cargo audit clean
- Panic-safe terminal cleanup via TerminalGuard Drop impl
- Synthetic sample fixtures for all 4 formats (zero personal data)
