// Modules live in `src/lib.rs` (the agx library crate) so the bench
// harness under `benches/` and future integration tests can reuse them
// without duplicating code. This binary is a thin shell around the
// library.
use agx::{
    annotations, browser, corpus, debug_unknowns, diff_tui, export, format, loader, pii, slice,
    text::printable,
    timeline::{Step, compute_session_totals, compute_tool_stats, count_from_steps},
    tui,
};
use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::{Shell, generate};
use loader::load_session;
use std::collections::{HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

#[derive(Copy, Clone, Debug, ValueEnum)]
enum ExportFormat {
    Md,
    Html,
    Json,
    /// `OpenAI` fine-tuning JSONL (one JSON object per session,
    /// `{messages: [{role, content, tool_calls?, tool_call_id?}]}`).
    /// See docs/suite-conventions.md §5 for the stability contract.
    #[value(name = "trajectory-openai")]
    TrajectoryOpenai,
}

#[derive(Parser, Debug)]
#[command(name = "agx", version, about = "Step-through debugger for your agent")]
struct Cli {
    /// Path to a session file (Claude Code JSONL, Codex CLI JSONL, or Gemini CLI JSON).
    /// Omit to browse recent sessions from ~/.claude, ~/.codex, and ~/.gemini.
    session: Option<PathBuf>,

    /// Print a summary of the parsed timeline and exit (no TUI)
    #[arg(long)]
    summary: bool,

    /// Compare two sessions side-by-side (text summary). Slice flags
    /// apply to both sessions.
    #[arg(long, conflicts_with_all = ["summary", "export"])]
    diff: Option<PathBuf>,

    /// Launch the interactive side-by-side diff TUI instead of the
    /// text summary. Requires `--diff <path>`. Mutually exclusive
    /// with `--summary` / `--export` since those own stdout.
    #[arg(long, requires = "diff", conflicts_with_all = ["summary", "export"])]
    diff_tui: bool,

    /// Live mode: watch for file changes and auto-refresh. TUI only.
    #[arg(long, conflicts_with_all = ["summary", "export", "diff", "scan_pii"])]
    live: bool,

    /// Generate shell completions and print to stdout
    #[arg(long, value_name = "SHELL")]
    completions: Option<Shell>,

    /// Scan the session for entry types or fields the parser doesn't recognize
    /// and print a report to stderr. Useful for diagnosing format drift.
    #[arg(long)]
    debug_unknowns: bool,

    /// Heuristic scan for PII / credentials in tool outputs and step
    /// detail. Reports matches by category (email, api-key shape,
    /// JWT, IPv4, SSH private-key header) with step index. Does NOT
    /// mutate — pair with `--redact` when the intent is to scrub.
    /// Output: human-readable text. Phase 6.4 dataset-prep workflow.
    #[arg(long, conflicts_with_all = ["summary", "export", "diff"])]
    scan_pii: bool,

    /// Suppress cost estimates in --summary, stats overlay, and TUI status
    /// bar. Token counts are still shown. Use when working with unpriced
    /// custom models or when cost estimates are noise.
    #[arg(long, global = true)]
    no_cost: bool,

    /// Export the session to stdout in the given format instead of
    /// launching the TUI. Mutually exclusive with --summary.
    #[arg(long, value_enum, value_name = "FORMAT", conflicts_with = "summary")]
    export: Option<ExportFormat>,

    /// Mask literal substrings in exported output (tool inputs and
    /// tool results). Repeat the flag to mask multiple patterns. Every
    /// match is replaced with `[REDACTED]`. Useful before publishing
    /// trajectories as a training dataset — strip API keys, paths,
    /// usernames that crept into shell output. Applies to every
    /// `--export` format, including tool names, model names, tool-call
    /// IDs, and annotation text.
    // The conflicts are needed too: clap waives `requires` when the required
    // flag conflicts with one that is present.
    #[arg(
        long,
        value_name = "NEEDLE",
        requires = "export",
        conflicts_with_all = ["summary", "diff", "scan_pii"]
    )]
    redact: Vec<String>,

    /// Print load / parse / render timing breakdown to stderr. Hidden
    /// diagnostic flag for performance-regression reports.
    #[arg(long, hide = true)]
    bench: bool,

    /// Only include steps at or after this offset from the session's
    /// first step. Duration grammar: `30s` / `5m` / `2h` / `1d`, or
    /// compounds like `1h30m`, or a bare integer (seconds). Applied
    /// after load, before rendering.
    #[arg(long, value_name = "DURATION")]
    after: Option<String>,

    /// Only include steps strictly before this offset from the
    /// session's first step. Same duration grammar as `--after`.
    #[arg(long, value_name = "DURATION")]
    before: Option<String>,

    /// Only include steps at or after this 0-based index.
    #[arg(long, value_name = "N", conflicts_with = "range")]
    after_step: Option<usize>,

    /// Only include steps strictly before this 0-based index.
    #[arg(long, value_name = "N", conflicts_with = "range")]
    before_step: Option<usize>,

    /// Shorthand for combining --after-step and --before-step.
    /// Syntax: `start..end` (exclusive end), or open-ended `..500`,
    /// `100..`, or just `..` for a no-op.
    #[arg(long, value_name = "RANGE")]
    range: Option<String>,

    /// Launch the TUI with the cursor pre-positioned at this 0-indexed
    /// step, numbered as in the full session (the indices `--export json`
    /// and `--scan-pii` print). Under a slice, lands on the first visible
    /// step at or after it; past the end, clamps to the last. Ignored in
    /// `--summary` / `--export` / `--diff`-text modes since those don't
    /// render a cursor. The public contract for sift's Timeline-jump
    /// integration per docs/suite-conventions.md §5 — sift's `t`
    /// keybind in `sift review` spawns `agx --jump-to <N> <session>`
    /// to land the user directly on the step a pending write came
    /// from.
    #[arg(long, value_name = "STEP")]
    jump_to: Option<usize>,

    /// In `--live` mode, fire a desktop notification whenever a newly
    /// arrived `tool_result` looks like a failure (per the
    /// `is_error_result` heuristic). Requires `--live`. Opt-in compile
    /// feature: rebuild with `--features notifications`.
    #[arg(long, requires = "live")]
    notify_on_error: bool,

    /// In `--live` mode, alert when a subagent hands back a "tests
    /// pass" report its own transcript doesn't back: any `agx
    /// subagents` verdict other than `supported`. The alert shows in the
    /// status bar, and as a desktop notification on builds with
    /// `--features notifications`. Claude Code sessions only. Requires
    /// `--live`.
    #[arg(long, requires = "live")]
    notify_on_claims: bool,

    /// In `--live` mode, fire a desktop notification when the watched
    /// session hasn't grown for this duration. Same grammar as
    /// `--after` (`30s` / `5m` / `1h`, compounds, bare-int seconds).
    /// Requires `--live`. Opt-in compile feature: rebuild with
    /// `--features notifications`.
    #[arg(long, value_name = "DURATION", requires = "live")]
    notify_on_idle: Option<String>,

    /// Phase 5.4 — announces intent to use the experimental
    /// tool-call replay feature. Without this flag, `R` in the TUI
    /// is inert. Gated on top of this per-backend flags
    /// (`--allow-shell-replay` for Bash). Even with both flags,
    /// every replay still requires a `y` confirm in the TUI.
    #[arg(long, hide = true)]
    experimental_replay: bool,

    /// Phase 5.4 — allow shell-backend replays. Requires
    /// `--experimental-replay`. When set, `R` on a Bash `tool_use`
    /// step spawns `/bin/sh -c "<command>"` (with per-invocation
    /// confirm). Output appends to `<session>.replay.log` as JSONL;
    /// the original session file is never modified.
    #[arg(long, hide = true, requires = "experimental_replay")]
    allow_shell_replay: bool,

    /// Optional subcommand. When present, overrides the single-session
    /// flow. Today only `corpus` exists — it aggregates stats across
    /// every session file in a directory tree.
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Scan a directory tree, load every session in parallel, and print
    /// aggregate stats (per-model / per-tool / per-format breakdowns,
    /// totals, and cost). Unrecognized files are silently skipped.
    Corpus(CorpusArgs),
    /// Health-check report — agx version, default features, and
    /// which stepwise siblings (sift, rgx, agx-mcp) are installed.
    /// Matches `sift doctor` per docs/suite-conventions.md §2.
    Doctor(DoctorArgs),
    /// Show the subagents a Claude Code session delegated to, as a tree:
    /// which step spawned each one, its type and task, step count, and
    /// the report it handed back. Reads `<session>/subagents/` beside
    /// the session file.
    Subagents(SubagentsArgs),
}

#[derive(clap::Args, Debug)]
struct SubagentsArgs {
    /// Path to the parent Claude Code session (`<session-id>.jsonl`).
    session: PathBuf,

    /// Emit `{session, steps, subagents: [...]}` as JSON instead of a tree.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args, Debug)]
struct DoctorArgs {
    /// Emit the report as JSON instead of a human-readable summary.
    /// Shape:
    /// `{agx: {state, version, features},
    ///   agx_mcp / sift / rgx: {state, version?}}`
    /// where state ∈ {"ok", "missing", "unknown"}.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args, Debug)]
struct CorpusArgs {
    /// Directory to scan. Walks recursively up to `--max-depth`.
    dir: PathBuf,

    /// Keep only sessions matching ALL of the given filters. Value shapes:
    /// `model=<name>`, `tool=<name>`, or the bare keyword `errored`.
    /// Can be repeated.
    #[arg(long, value_name = "FILTER")]
    filter: Vec<String>,

    /// Emit the aggregate stats as JSON instead of a human-readable summary.
    #[arg(long)]
    json: bool,

    /// Maximum directory-tree depth to walk. Default is 8, enough for
    /// every format's canonical storage layout (Claude Code's
    /// `~/.claude/projects/<encoded>/<uuid>.jsonl` sits at depth 4 from
    /// `~/.claude`, Codex at depth 5 from `~/.codex`, etc.).
    #[arg(long, default_value_t = 8)]
    max_depth: usize,

    /// Print walk / load / aggregate timing breakdown to stderr.
    #[arg(long, hide = true)]
    bench: bool,

    /// Launch the interactive corpus TUI — session list + selected-session
    /// summary + drill-in to per-session step-through. Mutually exclusive
    /// with `--json` / `--jsonl` / `--trajectory-stats` (TUI owns the
    /// terminal).
    #[arg(long, conflicts_with_all = ["json", "jsonl", "trajectory_stats"])]
    tui: bool,

    /// Emit one JSON object per session to stdout (line-delimited JSON,
    /// not pretty-printed). Parse errors go to stderr. Pipe into `jq`
    /// / `xargs` / a file for eval or CI pipelines.
    #[arg(long, conflicts_with = "json")]
    jsonl: bool,

    /// Exit with a nonzero status when any parse error or any tool-error
    /// result is present in the corpus. Orthogonal to rendering mode;
    /// combine with any of --json / --jsonl / --tui / default text.
    #[arg(long)]
    fail_on_errored: bool,

    /// Replace the default aggregate output with a distributional
    /// breakdown: per-session percentiles (min / p50 / p90 / p99 /
    /// max / mean / total) for steps, tool calls, `tokens_in`, `tokens_out`;
    /// plus branched / annotated / errored rates. Combines with
    /// `--json` for machine-readable output. Phase 6.2 spot-check
    /// for dataset prep.
    #[arg(long)]
    trajectory_stats: bool,

    /// Keep only the N most-recent sessions (by mtime descending)
    /// after filters. Applied *after* `--filter` so
    /// `--filter model=X --sample 20` gives the 20 newest X-model
    /// sessions. Deterministic — random sampling is a follow-up
    /// tracked in the roadmap.
    #[arg(long, value_name = "N")]
    sample: Option<usize>,
}

// `load_session` itself lives in src/loader.rs so both the single-session
// flow below and the corpus subcommand dispatch through the same entry.

/// Print a PII scan report to stdout. Groups matches by category and
/// shows the first match from each category with its step index. The
/// intent is "fast glance — do I have anything to redact before
/// publishing this session?" rather than a full secrets-management
/// tool. Exit code 0 whether or not matches are found (the dataset-
/// prep workflow is iterative — scan, redact, re-scan).
/// Probe a sibling tool by spawning `<tool> --version`. Returns
/// `None` when the binary isn't on PATH or the spawn fails;
/// returns `Some(stdout.trim().first_line())` on success. The first
/// line convention matches every stepwise tool — their
/// `--version` output starts with `name X.Y.Z` on line 1 and may
/// have feature banners or build info on subsequent lines.
fn probe_tool_version(bin: &str) -> Option<String> {
    use std::process::Command;
    let output = Command::new(bin).arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout.lines().next()?.trim().to_string();
    if first_line.is_empty() {
        None
    } else {
        Some(first_line)
    }
}

/// Render the doctor report. Matches the four-state shape from
/// `sift doctor` (sift uses `ok / too-old / unknown / missing`);
/// agx v0.1 ships only the `ok` / `missing` / `unknown` states
/// because the cross-tool compat table doesn't commit to version
/// floors yet. `too-old` becomes meaningful once the table lands
/// minimums — per docs/stability.md.
fn run_doctor(args: &DoctorArgs) -> Result<()> {
    // Self: we know our own version statically.
    let agx_version = env!("CARGO_PKG_VERSION").to_string();
    // Feature list — populated at compile time so the output reflects
    // the actual binary's capabilities.
    let mut features: Vec<&'static str> = Vec::new();
    if cfg!(feature = "otel-proto") {
        features.push("otel-proto");
    }
    if cfg!(feature = "embedding-search") {
        features.push("embedding-search");
    }
    if cfg!(feature = "notifications") {
        features.push("notifications");
    }

    // Siblings: agx-mcp / sift / rgx. Probed in the same order as
    // the suite-conventions §2 table so humans scanning the output
    // see the expected reading order.
    let agx_mcp = probe_tool_version("agx-mcp");
    let sift = probe_tool_version("sift");
    let rgx = probe_tool_version("rgx");

    if args.json {
        let mut payload = serde_json::Map::new();
        payload.insert(
            "agx".into(),
            serde_json::json!({
                "state": "ok",
                "version": agx_version,
                "features": features,
            }),
        );
        payload.insert("agx_mcp".into(), sibling_json(&agx_mcp));
        payload.insert("sift".into(), sibling_json(&sift));
        payload.insert("rgx".into(), sibling_json(&rgx));
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    // Text output — fixed-width label column so entries align in a
    // terminal without reaching for a tabwriter crate.
    println!("agx doctor\n");
    let feat = if features.is_empty() {
        "default".to_string()
    } else {
        features.join(", ")
    };
    println!("  {:<10} ok     ({agx_version}, features: {feat})", "agx:");
    print_sibling("agx-mcp:", agx_mcp.as_deref());
    print_sibling("sift:", sift.as_deref());
    print_sibling("rgx:", rgx.as_deref());

    let detected = [&agx_mcp, &sift, &rgx]
        .iter()
        .filter(|v| v.is_some())
        .count();
    println!("\nstepwise suite: {detected} of 3 siblings present");
    Ok(())
}

fn sibling_json(version: &Option<String>) -> serde_json::Value {
    match version {
        Some(v) => serde_json::json!({"state": "ok", "version": v}),
        None => serde_json::json!({"state": "missing"}),
    }
}

fn print_sibling(label: &str, version: Option<&str>) {
    match version {
        Some(v) => println!("  {label:<10} ok     ({v})"),
        None => println!("  {label:<10} missing"),
    }
}

fn run_subagents(args: &SubagentsArgs) -> Result<()> {
    use agx::subagents::{self, Spawner};
    let tree = subagents::load_tree(&args.session)?;

    if args.json {
        let payload = serde_json::json!({
            "session": tree.session,
            "steps": tree.steps.len(),
            "subagents": tree.subagents,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    println!("{}", tree.session.display());
    println!(
        "  {} steps, {} subagents",
        tree.steps.len(),
        tree.subagents.len()
    );
    print_subagent_children(&tree.subagents, &Spawner::Session, 1);
    let unlinked: Vec<_> = tree
        .subagents
        .iter()
        .filter(|s| s.spawned_by == Spawner::Unknown)
        .collect();
    if !unlinked.is_empty() {
        println!("\n  unlinked (no matching spawn call):");
        for sub in unlinked {
            print_subagent(sub, 2);
            let me = Spawner::Subagent {
                agent_id: sub.agent_id.clone(),
            };
            print_subagent_children(&tree.subagents, &me, 3);
        }
    }
    Ok(())
}

/// `subs` is sorted by spawn step, so children print in delegation order.
fn print_subagent_children(
    subs: &[agx::subagents::Subagent],
    parent: &agx::subagents::Spawner,
    depth: usize,
) {
    for sub in subs.iter().filter(|s| &s.spawned_by == parent) {
        print_subagent(sub, depth);
        let me = agx::subagents::Spawner::Subagent {
            agent_id: sub.agent_id.clone(),
        };
        print_subagent_children(subs, &me, depth + 1);
    }
}

fn print_subagent(sub: &agx::subagents::Subagent, depth: usize) {
    use agx::timeline::truncate;
    let pad = "  ".repeat(depth);
    let at = sub
        .spawn_step
        .map_or_else(|| "step ?".to_string(), |i| format!("step {i}"));
    println!(
        "\n{pad}{at}  agent {}  {}  {}",
        printable(&sub.agent_id),
        printable(sub.agent_type.as_deref().unwrap_or("(unknown type)")),
        printable(sub.description.as_deref().unwrap_or("")),
    );
    let mut facts = vec![format!("{} steps", sub.step_count)];
    match sub.finished {
        Some(true) => facts.push("finished".into()),
        Some(false) => facts.push("unfinished".into()),
        None => {}
    }
    if let Some(branch) = &sub.worktree_branch {
        facts.push(format!("branch {}", printable(branch)));
    }
    println!("{pad}  {}", facts.join(" · "));
    if let Some(err) = &sub.load_error {
        println!("{pad}  load error: {}", printable(&truncate(err, 100)));
    }
    match sub.reports.as_slice() {
        [] => println!("{pad}  report: (none handed back)"),
        reports => {
            for r in reports {
                println!("{pad}  report: {}", printable(&truncate(r, 100)));
            }
        }
    }
    if let Some(check) = &sub.claim_check {
        print_claim_check(check, &pad);
    }
}

/// Problem verdicts print in capitals so they stand out in a long tree.
fn print_claim_check(check: &agx::claims::ClaimCheck, pad: &str) {
    use agx::claims::Verdict;
    let run = check.last_run.as_ref().map(|r| {
        let filter = r
            .filter
            .as_deref()
            .map(|f| format!(", filtered by `{}`", printable(f)))
            .unwrap_or_default();
        format!(
            "last test run (step {}{filter}): {} passed, {} failed",
            r.step, r.passed, r.failed
        )
    });
    let line = match (check.verdict, &check.last_run) {
        (Verdict::Supported, _) => format!("supported, {}", run.unwrap_or_default()),
        (Verdict::Contradicted, _) => format!("CONTRADICTED, {}", run.unwrap_or_default()),
        (Verdict::Stale, _) => format!(
            "STALE, {} file edit(s) after {}",
            check.edits_after_run,
            run.unwrap_or_default()
        ),
        (Verdict::Unverified, None) => {
            "UNVERIFIED, no test run found in the transcript".to_string()
        }
        (Verdict::Unverified, Some(r)) if r.passed == 0 => {
            format!("UNVERIFIED, no tests ran: {}", run.unwrap_or_default())
        }
        (Verdict::Unverified, Some(_)) if check.later_unparsed_runs > 0 => format!(
            "UNVERIFIED, a later test command's output couldn't be read; last readable run: {}",
            run.unwrap_or_default()
        ),
        (Verdict::Unverified, Some(_)) => format!(
            "UNVERIFIED, the claim covers all tests but the run was filtered: {}",
            run.unwrap_or_default()
        ),
    };
    println!("{pad}  check: {line}");
    if let (Some(claimed), Some(run)) = (check.claimed_count, &check.last_run)
        && claimed != run.passed
    {
        println!(
            "{pad}         report says {claimed} tests; last run passed {}",
            run.passed
        );
    }
    if check.later_unparsed_runs > 0 {
        let when = if check.last_run.is_some() {
            "later "
        } else {
            ""
        };
        println!(
            "{pad}         {} {when}test command(s) had no recognizable summary",
            check.later_unparsed_runs
        );
    }
}

/// `index_map` gives original step indices when the session was sliced.
fn print_pii_scan(steps: &[Step], index_map: Option<&[usize]>) {
    use std::collections::BTreeMap;
    let matches = pii::scan_steps(steps);
    if matches.is_empty() {
        println!("agx --scan-pii: no matches");
        return;
    }
    // Group by category for a tidy summary. BTreeMap keeps the
    // output order stable across runs.
    let mut by_cat: BTreeMap<&str, Vec<&pii::Match>> = BTreeMap::new();
    for m in &matches {
        by_cat.entry(m.category.label()).or_default().push(m);
    }
    println!(
        "agx --scan-pii: {} match(es) across {} categor(ies)",
        matches.len(),
        by_cat.len()
    );
    for (cat, hits) in &by_cat {
        println!("  {cat:<24} {:>3} match(es)", hits.len());
        // Every distinct value in full, because each one is a `--redact`
        // needle. Steps are 0-based original indices, as `--jump-to` takes.
        let mut by_value: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for h in hits {
            let orig = index_map
                .and_then(|m| m.get(h.step_index).copied())
                .unwrap_or(h.step_index);
            by_value.entry(&h.snippet).or_default().push(orig);
        }
        for (value, at) in &by_value {
            let mut preview: Vec<String> = at.iter().take(3).map(ToString::to_string).collect();
            if at.len() > 3 {
                preview.push(format!("+{} more", at.len() - 3));
            }
            println!("    {}  [step {}]", printable(value), preview.join(", "));
        }
    }
    println!();
    println!("agx: to scrub these, export with `--export <FORMAT> --redact <NEEDLE> …`");
}

fn print_diff(path_a: &Path, steps_a: &[Step], path_b: &Path, steps_b: &[Step]) {
    let fmt_a = format::detect(path_a).map_or_else(|_| "?".into(), |f| f.to_string());
    let fmt_b = format::detect(path_b).map_or_else(|_| "?".into(), |f| f.to_string());
    let counts_a = count_from_steps(steps_a);
    let counts_b = count_from_steps(steps_b);
    let stats_a = compute_tool_stats(steps_a);
    let stats_b = compute_tool_stats(steps_b);

    println!("agx diff\n");
    println!(
        "  {:<40} {:<40}",
        format!("A: {} ({})", fmt_a, path_a.display()),
        format!("B: {} ({})", fmt_b, path_b.display())
    );
    println!();
    println!(
        "  {:<40} {:<40}",
        format!("Steps: {}", steps_a.len()),
        format!("Steps: {}", steps_b.len())
    );
    println!(
        "  {:<40} {:<40}",
        format!(
            "user:{} asst:{} tool:{} result:{}",
            counts_a.user, counts_a.assistant, counts_a.tool_uses, counts_a.tool_results
        ),
        format!(
            "user:{} asst:{} tool:{} result:{}",
            counts_b.user, counts_b.assistant, counts_b.tool_uses, counts_b.tool_results
        ),
    );
    println!();

    let names_a: HashSet<String> = stats_a.iter().map(|s| s.name.clone()).collect();
    let names_b: HashSet<String> = stats_b.iter().map(|s| s.name.clone()).collect();

    // Build lookup maps once so the pairing loop is O(both) instead of
    // O(both · |stats|) linear scans, and no longer needs `.unwrap()`.
    let map_a: HashMap<&str, &agx::timeline::ToolStats> =
        stats_a.iter().map(|s| (s.name.as_str(), s)).collect();
    let map_b: HashMap<&str, &agx::timeline::ToolStats> =
        stats_b.iter().map(|s| (s.name.as_str(), s)).collect();

    let both: Vec<&String> = names_a.intersection(&names_b).collect();
    println!("  Tools in both ({}):", both.len());
    for name in &both {
        let Some((a, b)) = map_a.get(name.as_str()).zip(map_b.get(name.as_str())) else {
            continue;
        };
        #[allow(clippy::cast_possible_wrap)]
        let delta = b.use_count as i64 - a.use_count as i64;
        let sign = if delta >= 0 { "+" } else { "" };
        println!(
            "    {:<20} A:{:<4} B:{:<4} ({sign}{delta})",
            printable(name),
            a.use_count,
            b.use_count
        );
    }
    let only_a: Vec<&String> = names_a.difference(&names_b).collect();
    let only_b: Vec<&String> = names_b.difference(&names_a).collect();
    if !only_a.is_empty() {
        let list: Vec<String> = only_a.iter().map(|s| printable(s)).collect();
        println!("  Tools only in A: {}", list.join(", "));
    }
    if !only_b.is_empty() {
        let list: Vec<String> = only_b.iter().map(|s| printable(s)).collect();
        println!("  Tools only in B: {}", list.join(", "));
    }

    let errors_a: usize = stats_a.iter().map(|s| s.error_count).sum();
    let errors_b: usize = stats_b.iter().map(|s| s.error_count).sum();
    println!();
    println!(
        "  {:<40} {:<40}",
        format!("Errors: {errors_a}"),
        format!("Errors: {errors_b}")
    );
}

/// The TUIs would paint escape codes into a file or pipe.
fn require_terminal() -> Result<()> {
    if std::io::stdout().is_terminal() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "the TUI needs a terminal on stdout; use --summary or --export to print"
        ))
    }
}

/// Let a closed stdout pipe (`agx … | head`) end the process quietly, as
/// Unix filters do, instead of panicking in `println!`.
fn exit_quietly_on_closed_pipe() {
    #[cfg(unix)]
    // SAFETY: runs on the main thread before any other is spawned, and
    // SIG_DFL installs no handler code.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

impl Cli {
    /// Session-mode flags given alongside a subcommand, which would
    /// otherwise be silently ignored. `--no-cost` is global and `corpus`
    /// reads it, so it isn't listed.
    fn session_flags_with_subcommand(&self) -> Option<&'static str> {
        self.command.as_ref()?;
        let given = [
            (self.session.is_some(), "a session path"),
            (self.summary, "--summary"),
            (self.diff.is_some(), "--diff"),
            (self.diff_tui, "--diff-tui"),
            (self.live, "--live"),
            (self.debug_unknowns, "--debug-unknowns"),
            (self.scan_pii, "--scan-pii"),
            (self.export.is_some(), "--export"),
            (!self.redact.is_empty(), "--redact"),
            (self.bench, "--bench"),
            (self.after.is_some(), "--after"),
            (self.before.is_some(), "--before"),
            (self.after_step.is_some(), "--after-step"),
            (self.before_step.is_some(), "--before-step"),
            (self.range.is_some(), "--range"),
            (self.jump_to.is_some(), "--jump-to"),
            (self.notify_on_error, "--notify-on-error"),
            (self.notify_on_claims, "--notify-on-claims"),
            (self.notify_on_idle.is_some(), "--notify-on-idle"),
            (self.experimental_replay, "--experimental-replay"),
            (self.allow_shell_replay, "--allow-shell-replay"),
        ];
        given
            .into_iter()
            .find(|(set, _)| *set)
            .map(|(_, name)| name)
    }

    /// Whether this invocation only prints to stdout (no TUI).
    fn prints_only(&self) -> bool {
        match &self.command {
            Some(Commands::Corpus(args)) => !args.tui,
            Some(_) => true,
            None => {
                self.completions.is_some()
                    || self.scan_pii
                    || self.summary
                    || self.export.is_some()
                    || (self.diff.is_some() && !self.diff_tui)
            }
        }
    }
}

/// Exit codes follow suite-conventions §2: 1 for a tripped `--fail-on-errored`
/// gate, 2 for errors (clap already uses 2 for bad arguments).
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            let gate = e.downcast_ref::<corpus::ErroredGate>().is_some();
            std::process::ExitCode::from(if gate { 1 } else { 2 })
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let prints_only = cli.prints_only();
    if let Some(flag) = cli.session_flags_with_subcommand() {
        return Err(anyhow::anyhow!(
            "{flag} applies to a single session and can't be used with a subcommand"
        ));
    }
    if cli.prints_only() {
        exit_quietly_on_closed_pipe();
    }

    if let Some(shell) = cli.completions {
        let mut cmd = Cli::command();
        generate(shell, &mut cmd, "agx", &mut std::io::stdout());
        return Ok(());
    }

    // `agx doctor` is the smallest and most stateless subcommand —
    // dispatch before corpus so a user without a session can still
    // ask "what's installed?" without seeing any of the single-
    // session scaffolding errors.
    if let Some(Commands::Doctor(args)) = &cli.command {
        return run_doctor(args);
    }

    if let Some(Commands::Subagents(args)) = &cli.command {
        return run_subagents(args);
    }

    // `agx corpus <dir>` subcommand takes over before the single-session
    // flow when the user asks for corpus-level analytics.
    if let Some(Commands::Corpus(args)) = cli.command {
        let filters = args
            .filter
            .iter()
            .map(|s| corpus::Filter::parse(s))
            .collect::<Result<Vec<_>>>()?;
        let corpus_args = corpus::CorpusArgs {
            dir: args.dir,
            filters,
            json: args.json,
            no_cost: cli.no_cost,
            max_depth: args.max_depth,
            bench: args.bench,
            tui: args.tui,
            jsonl: args.jsonl,
            fail_on_errored: args.fail_on_errored,
            trajectory_stats: args.trajectory_stats,
            sample: args.sample,
        };
        // agx-core doesn't carry TUI deps, so it can't drop into
        // the interactive corpus TUI itself. The bin crate owns
        // `corpus_tui::run`; thread it through as the launcher.
        return corpus::run(&corpus_args, &|parsed, stats, no_cost| {
            require_terminal()?;
            agx::corpus_tui::run(parsed, stats, no_cost)
        });
    }

    let session_path = if let Some(p) = cli.session {
        p
    } else if cli.diff.is_some() {
        return Err(anyhow::anyhow!(
            "--diff requires a session path as the first argument"
        ));
    } else if cli.prints_only() {
        // The picker is interactive and writes to stdout, which this mode
        // owns.
        return Err(anyhow::anyhow!(
            "a session path is required with --summary, --export or --scan-pii"
        ));
    } else {
        require_terminal()?;
        let files = browser::discover_all();
        match browser::prompt_user_to_choose(&files)? {
            Some(p) => p,
            None => return Ok(()),
        }
    };

    if cli.debug_unknowns {
        let fmt = format::detect(&session_path)?;
        let report = debug_unknowns::scan(fmt, &session_path)?;
        report.print(&mut std::io::stderr())?;
        if let Some(other) = &cli.diff {
            let report = debug_unknowns::scan(format::detect(other)?, other)?;
            report.print(&mut std::io::stderr())?;
        }
    }

    // Bench timing wraps the whole load path so users filing perf issues
    // can attach a concrete number. Writes to stderr so stdout stays
    // pipeable for --summary / --export.
    let load_start = std::time::Instant::now();
    let steps = load_session(&session_path)?;
    if cli.bench {
        eprintln!(
            "[bench] load: {:.2}ms ({} steps)",
            load_start.elapsed().as_secs_f64() * 1000.0,
            steps.len()
        );
    }

    // Resolve and apply slicing (--range / --after-step / --before-step /
    // --after / --before). The range string takes precedence over the
    // scalar step bounds (clap-level `conflicts_with = "range"` on the
    // scalars means we won't see both from the same invocation, but
    // checking here keeps the precedence obvious).
    let range = if let Some(r) = cli.range.as_deref() {
        slice::parse_step_range(r)?
    } else {
        slice::step_range_from_bounds(cli.after_step, cli.before_step)
    };
    let after_ms = cli
        .after
        .as_deref()
        .map(slice::parse_duration_ms)
        .transpose()?;
    let before_ms = cli
        .before
        .as_deref()
        .map(slice::parse_duration_ms)
        .transpose()?;
    slice::warn_if_time_filter_ignored(&steps, after_ms, before_ms);
    let sliced_any = !range.is_identity() || after_ms.is_some() || before_ms.is_some();
    // `index_map[view_idx]` = original step index. `None` when nothing
    // was sliced. Annotations and replay logs are keyed by original
    // index, so every consumer of a sliced view translates through it.
    let (steps, index_map) = if sliced_any {
        let before_count = steps.len();
        let (sliced, map) = slice::slice_steps_indexed(steps, &range, after_ms, before_ms);
        if cli.bench {
            eprintln!("[bench] slice: {} → {} steps", before_count, sliced.len());
        }
        (sliced, Some(map))
    } else {
        (steps, None)
    };

    // Run without a terminal (an agent, a CI log), the --debug-unknowns
    // report is the whole job; there's no TUI to open. Checked after the
    // load and slice flags so bad input still fails.
    if cli.debug_unknowns && !prints_only && !std::io::stdout().is_terminal() {
        return Ok(());
    }

    if cli.scan_pii {
        // PII scan is a non-interactive mode that takes over stdout;
        // mutually compatible with slice flags (scan operates on the
        // already-sliced steps) but not with TUI or export flows.
        print_pii_scan(&steps, index_map.as_deref());
        return Ok(());
    }

    if let Some(diff_path) = &cli.diff {
        let mut steps_b = load_session(diff_path)?;
        if sliced_any {
            steps_b = slice::slice_steps(steps_b, &range, after_ms, before_ms);
        }
        if cli.diff_tui {
            // Interactive two-pane diff — requires both session formats
            // for the header labels.
            let fmt_a =
                format::detect(&session_path).map_or_else(|_| "?".into(), |f| f.to_string());
            let fmt_b = format::detect(diff_path).map_or_else(|_| "?".into(), |f| f.to_string());
            require_terminal()?;
            diff_tui::run(
                &steps,
                &steps_b,
                &session_path,
                diff_path,
                &fmt_a,
                &fmt_b,
                cli.no_cost,
            )?;
        } else {
            print_diff(&session_path, &steps, diff_path, &steps_b);
        }
        return Ok(());
    }

    if let Some(fmt) = cli.export {
        // Redact first (no-op when `--redact` wasn't passed), then
        // recompute totals on the redacted shape so any model /
        // token counts that happened to contain a redacted substring
        // stay internally consistent. Every exporter below sees the
        // same redacted slice.
        let steps = export::redacted_steps(&steps, &cli.redact);
        let totals = compute_session_totals(&steps);
        // Load annotations eagerly for export so the rendered output
        // reflects on-disk notes. Fault-tolerant: a missing or malformed
        // notes file returns an empty set without erroring.
        // Notes are keyed by original step index — re-key them onto the
        // sliced positions, then redact with the same patterns as steps.
        let annotations = annotations::Annotations::load_for(&session_path);
        let annotations = match &index_map {
            Some(map) => annotations.remapped(map),
            None => annotations,
        }
        .redacted(&cli.redact);
        let ann_ref = if annotations.is_empty() {
            None
        } else {
            Some(&annotations)
        };
        let out = match fmt {
            ExportFormat::Json => export::json(&steps, &totals, ann_ref)?,
            ExportFormat::Md => export::markdown(&steps, &totals, cli.no_cost, ann_ref),
            ExportFormat::Html => export::html(&steps, &totals, cli.no_cost, ann_ref),
            ExportFormat::TrajectoryOpenai => export::trajectory_openai(&steps)?,
        };
        print!("{out}");
        return Ok(());
    }

    if cli.summary {
        let fmt = format::detect(&session_path)?;
        let counts = count_from_steps(&steps);
        let totals = compute_session_totals(&steps);
        println!("Loaded {} session from {}", fmt, session_path.display());
        println!(
            "  {} timeline steps: {} user, {} assistant, {} tool_uses, {} tool_results",
            steps.len(),
            counts.user,
            counts.assistant,
            counts.tool_uses,
            counts.tool_results
        );
        if totals.has_tokens() {
            println!(
                "  {} input tokens, {} output, {} cache_read, {} cache_create",
                totals.tokens_in, totals.tokens_out, totals.cache_read, totals.cache_create
            );
        }
        if !totals.unique_models.is_empty() {
            println!("  models: {}", printable(&totals.unique_models.join(", ")));
        }
        if !cli.no_cost {
            match totals.cost_usd {
                Some(c) => println!("  estimated cost: ${c:.4} USD"),
                None if totals.has_tokens() => {
                    println!("  estimated cost: (unknown — no pricing entry for model)");
                }
                None => {}
            }
        }
        println!("First 20:");
        for (i, step) in steps.iter().take(20).enumerate() {
            println!("  {:>3}  {}", i + 1, printable(&step.label));
        }
        return Ok(());
    }

    let reload_fn: Option<Box<tui::ReloadFn>> = if cli.live {
        let path = session_path.clone();
        // Re-apply the same slice on every reload, or the first poll
        // swaps the sliced view for the whole session.
        Some(Box::new(move || {
            let steps = load_session(&path)?;
            Ok(if sliced_any {
                let (steps, map) = slice::slice_steps_indexed(steps, &range, after_ms, before_ms);
                (steps, Some(map))
            } else {
                (steps, None)
            })
        }))
    } else {
        None
    };

    // Build the notify config. Idle duration parsing reuses the same
    // duration grammar as `--after` / `--before` for consistency. When
    // the `notifications` feature is off and the user passed a flag,
    // print a one-time stderr hint so the flag isn't silently a no-op
    // and proceed without notifications (same posture as the
    // semantic-search feature-off dispatch).
    let notify_idle_ms = cli
        .notify_on_idle
        .as_deref()
        .map(slice::parse_duration_ms)
        .transpose()?;
    if (cli.notify_on_error || notify_idle_ms.is_some()) && !cfg!(feature = "notifications") {
        eprintln!("agx: {}", agx::notify::FEATURE_DISABLED_MESSAGE);
    }
    let notify_cfg = tui::NotifyConfig {
        on_error: cli.notify_on_error,
        on_claims: cli.notify_on_claims,
        on_idle_ms: notify_idle_ms,
    };

    let replay_cfg = agx::replay::ReplayConfig {
        enabled: cli.experimental_replay,
        allow_shell: cli.allow_shell_replay,
    };

    require_terminal()?;
    tui::run(
        steps,
        reload_fn.as_deref(),
        cli.no_cost,
        Some(&session_path),
        index_map.as_deref(),
        cli.jump_to,
        notify_cfg,
        replay_cfg,
    )?;
    Ok(())
}
