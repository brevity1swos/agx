//! Check a subagent's "tests pass" claim against its own transcript.
//!
//! A subagent's hand-back report is prose; the transcript holds what it
//! actually ran. This module finds the report sentence that claims tests
//! pass, finds the last test run in the transcript by parsing runner
//! summary lines out of tool results, and compares the two:
//!
//! - **contradicted** — the last run had failures.
//! - **stale** — files were edited (Write / Edit / `MultiEdit` /
//!   `NotebookEdit`) after the last run, so it doesn't cover the final code.
//! - **unverified** — no parseable test run in the transcript, a last
//!   run that executed no tests (a filter that matched nothing), a later
//!   test command whose output can't be read (cut off, or an unknown
//!   runner), or a filtered last run behind a claim about all tests.
//! - **supported** — the last run passed and nothing was edited after it.
//!
//! Only the exit summary is trusted, never `is_error`: piping a test
//! command through `tail` hides its exit code, so a failing run is often
//! recorded as a successful tool call. Recognized summaries: cargo
//! (`test result:`, plus test binaries that crashed before printing one),
//! cargo-nextest (`Summary [ … ] N tests run: …`), pytest
//! (`=== N passed … ===` and the unbanded `-q` form `N passed in 0.10s`),
//! jest (`Tests: …`), vitest (`Tests  … (N)`). Edits made through Bash
//! (`sed -i`, heredocs) are not detected.

use crate::timeline::{Step, StepKind};
use serde::Serialize;

const EDIT_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit"];

pub(crate) const SHELL_TOOLS: &[&str] = &["Bash", "PowerShell"];

/// Edits to these files can't change test outcomes, so they don't make a
/// run stale.
const DOC_EXTENSIONS: &[&str] = &["md", "markdown", "txt", "rst", "adoc"];

/// Runner invocations, used to flag test commands whose output had no
/// recognizable summary. Bare `vitest` / `jest` would also match package
/// names in `npm view` and grep output, so only invocation forms are listed.
const TEST_COMMANDS: &[&str] = &[
    "cargo test",
    "cargo nextest",
    "pytest",
    "npm test",
    "npm run test",
    "pnpm test",
    "yarn test",
    "npx vitest",
    "vitest run",
    "npx jest",
    "go test",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestRun {
    /// 0-based step index of the tool result holding the summary.
    pub step: usize,
    pub passed: u64,
    pub failed: u64,
    /// The test-name filter the run's command passed (`cargo test foo`,
    /// `pytest -k foo`, `go test -run Foo`, `jest -t foo`), if any.
    pub filter: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Supported,
    Contradicted,
    Stale,
    Unverified,
}

impl Verdict {
    /// The verdict as it appears in `--json` output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Contradicted => "contradicted",
            Self::Stale => "stale",
            Self::Unverified => "unverified",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimCheck {
    /// The report sentence that claims tests pass.
    pub claim: String,
    /// A count stated in that sentence ("17 tests"), if any.
    pub claimed_count: Option<u64>,
    pub verdict: Verdict,
    pub last_run: Option<TestRun>,
    /// File-edit tool calls after `last_run`, not counting doc files.
    pub edits_after_run: usize,
    /// Test commands after `last_run` (or anywhere, without one) whose
    /// output carried no recognizable summary — e.g. redirected to a file.
    /// Nonzero means the verdict may rest on an earlier run than the last.
    pub later_unparsed_runs: usize,
}

/// Check `report` against `steps`. `None` when the report makes no
/// "tests pass" claim.
#[must_use]
pub fn check(report: &str, steps: &[Step]) -> Option<ClaimCheck> {
    let claim = find_pass_claim(report)?;
    let claimed_count = claimed_count(&claim);

    let mut last_run: Option<TestRun> = None;
    // Where the last run started: edits issued alongside it come after.
    let mut run_start = 0;
    let mut unparsed: Vec<(usize, Option<String>)> = Vec::new();
    for (i, step) in steps.iter().enumerate() {
        // Only shell output is evidence: a Read of an old log would pass
        // for a run, and the hand-back call's input quotes the report.
        let from_shell = step
            .tool_name
            .as_deref()
            .is_some_and(|n| SHELL_TOOLS.contains(&n));
        if step.kind != StepKind::ToolResult || !from_shell {
            continue;
        }
        let (input, output) = split_result_detail(&step.detail);
        let started = steps[..i]
            .iter()
            .rposition(|s| s.kind == StepKind::ToolUse && s.tool_call_id == step.tool_call_id)
            .unwrap_or(i);
        match parse_summary(&output) {
            Some((passed, failed)) => {
                let mut start = started;
                let mut filter = test_filter(input);
                // Printing a file is a run's summary only when a test
                // command since the last run sent its output elsewhere
                // (`cargo test > log`, then `tail log`); otherwise it's an
                // old log.
                if only_views_text(input) {
                    let redirected = unparsed
                        .iter()
                        .rfind(|(at, _)| last_run.as_ref().is_none_or(|run| *at > run.step));
                    let Some((at, its_filter)) = redirected else {
                        continue;
                    };
                    start = *at;
                    filter.clone_from(its_filter);
                }
                run_start = start;
                last_run = Some(TestRun {
                    step: i,
                    passed,
                    failed,
                    filter,
                });
            }
            None if invokes_test_command(input) => unparsed.push((started, test_filter(input))),
            None => {}
        }
    }
    let after = last_run.as_ref().map_or(0, |run| run.step);
    let later_unparsed_runs = unparsed.iter().filter(|(at, _)| *at >= after).count();

    let edits_after_run = if last_run.is_some() {
        steps[run_start..]
            .iter()
            .filter(|s| is_code_edit(s))
            .count()
    } else {
        0
    };

    let verdict = match &last_run {
        None => Verdict::Unverified,
        Some(run) if run.failed > 0 => Verdict::Contradicted,
        // "0 passed; 0 failed" passes vacuously, e.g. a filter with a typo.
        Some(run) if run.passed == 0 => Verdict::Unverified,
        // A later test command whose output couldn't be read (cut off,
        // crashed without stderr, an unknown runner) may have failed.
        Some(_) if later_unparsed_runs > 0 => Verdict::Unverified,
        Some(_) if edits_after_run > 0 => Verdict::Stale,
        Some(run) if run.filter.is_some() && claims_all_tests(&claim) => Verdict::Unverified,
        Some(_) => Verdict::Supported,
    };

    Some(ClaimCheck {
        claim,
        claimed_count,
        verdict,
        last_run,
        edits_after_run,
        later_unparsed_runs,
    })
}

/// Whether a shell call's `command` runs a test suite: a runner from
/// [`TEST_COMMANDS`] must start a command segment (after `&&`, `;`, `|`, or
/// a newline, past any `VAR=value` prefixes). A runner named inside a PR
/// body or commit message doesn't count.
fn invokes_test_command(input: &str) -> bool {
    !runner_invocations(&shell_command(input)).is_empty()
}

/// Whether every segment of a shell call's command only prints existing
/// text or sets up for that.
fn only_views_text(input: &str) -> bool {
    const VIEWERS: &[&str] = &[
        "cat", "head", "tail", "less", "more", "bat", "grep", "rg", "sed", "awk", "git", "gh",
        "cd", "echo", "ls", "wc", "sort", "uniq",
    ];
    let command = shell_command(input);
    let mut first_words = command
        .split(['\n', ';', '|', '&'])
        .filter_map(|segment| segment.split_whitespace().next())
        // `2>&1` splits into a bare fd number.
        .filter(|w| w.parse::<u32>().is_err())
        .peekable();
    first_words.peek().is_some() && first_words.all(|w| VIEWERS.contains(&w))
}

/// The first test-name filter among the runner invocations in a shell
/// call's command. Package and path selection (`-p x`, `pytest tests/`)
/// is not a filter; only arguments that pick tests by name are.
fn test_filter(input: &str) -> Option<String> {
    runner_invocations(&shell_command(input))
        .into_iter()
        .find_map(|(runner, args)| match runner {
            "cargo test" | "cargo nextest" => cargo_filter(runner, &args),
            "pytest" => flag_value(&args, &["-k"]).or_else(|| {
                args.iter()
                    .find(|a| a.contains("::"))
                    .map(std::string::ToString::to_string)
            }),
            "go test" => flag_value(&args, &["-run", "--run"]),
            _ => flag_value(&args, &["-t", "--testNamePattern"]),
        })
}

/// The `command` string of a shell call's `Input:` JSON.
fn shell_command(input: &str) -> String {
    input
        .split_once("Input:\n")
        .and_then(|(_, json)| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|v| v["command"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Each command segment that starts with a runner from [`TEST_COMMANDS`],
/// as (runner, the words after it). Redirections (`> out.log`, `2>`) are
/// dropped from the words so their targets don't read as filters.
fn runner_invocations(command: &str) -> Vec<(&'static str, Vec<&str>)> {
    command
        .split(['\n', ';', '|', '&'])
        .filter_map(|segment| {
            let words: Vec<&str> = segment.split_whitespace().collect();
            let words = strip_wrappers(&words);
            let joined = words.join(" ");
            let runner = TEST_COMMANDS.iter().find(|c| joined.starts_with(*c))?;
            let mut args = Vec::new();
            let mut rest = words[runner.split(' ').count()..].iter();
            while let Some(&word) = rest.next() {
                if word.contains(['>', '<']) {
                    if word.ends_with(['>', '<']) {
                        rest.next();
                    }
                    continue;
                }
                args.push(word);
            }
            // Flags that build, list or explain without running a test.
            const RUNS_NOTHING: &[&str] = &[
                "--no-run",
                "--list",
                "--list-tests",
                "--listTests",
                "--collect-only",
                "--co",
                "--help",
                "-h",
                "--version",
                "-V",
            ];
            if args.iter().any(|a| RUNS_NOTHING.contains(a)) {
                return None;
            }
            Some((*runner, args))
        })
        .collect()
}

/// Drop `VAR=value` prefixes and commands that just run another one.
fn strip_wrappers<'a, 'b>(mut words: &'b [&'a str]) -> &'b [&'a str] {
    loop {
        words = match words {
            [first, rest @ ..] if first.contains('=') && !first.starts_with('-') => rest,
            ["env" | "time" | "nice" | "command", rest @ ..] => rest,
            ["timeout", rest @ ..] => {
                let duration = rest.iter().position(|w| !w.starts_with('-'));
                &rest[duration.map_or(rest.len(), |i| i + 1)..]
            }
            ["python" | "python3", "-m", rest @ ..] => rest,
            ["uv" | "poetry" | "pipenv", "run", rest @ ..] => rest,
            _ => return words,
        };
    }
}

/// cargo test / nextest: a bare word picks tests by name, before or after
/// `--`; so does a nextest filterset (`-E`). Flags that take a value are
/// skipped together with it.
fn cargo_filter(runner: &str, args: &[&str]) -> Option<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-p",
        "--package",
        "--exclude",
        "-F",
        "--features",
        "--bin",
        "--test",
        "--example",
        "--bench",
        "--manifest-path",
        "-j",
        "--jobs",
        "--target",
        "--target-dir",
        "-P",
        "--profile",
        "--cargo-profile",
        "--color",
        "--message-format",
        "--config",
        "-Z",
        "--skip",
        "--test-threads",
        "--format",
        "--logfile",
    ];
    if let Some(expr) = flag_value(args, &["-E", "--filterset", "--filter-expr"]) {
        return Some(expr);
    }
    let mut words = args.iter();
    if runner == "cargo nextest" && args.first() == Some(&"run") {
        words.next();
    }
    while let Some(&word) = words.next() {
        if VALUE_FLAGS.contains(&word) {
            words.next();
        } else if !word.starts_with('-') {
            return Some(word.to_string());
        }
    }
    None
}

/// The value of the first of `flags` in `args`, as `-k expr` or `-k=expr`.
fn flag_value(args: &[&str], flags: &[&str]) -> Option<String> {
    args.iter().enumerate().find_map(|(i, arg)| {
        flags.iter().find_map(|flag| {
            if arg == flag {
                args.get(i + 1).map(std::string::ToString::to_string)
            } else {
                arg.strip_prefix(flag)
                    .and_then(|rest| rest.strip_prefix('='))
                    .map(str::to_string)
            }
        })
    })
}

/// Whether a claim covers the whole suite ("all pass", "the full suite")
/// rather than the tests a filter would select.
fn claims_all_tests(claim: &str) -> bool {
    words(&claim.to_lowercase()).any(|w| ["all", "full", "entire", "whole", "every"].contains(&w))
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// Whether the sentence mentions failures or skips other than to rule them
/// out: "2 failed" does, "0 failed" and "without any failures" don't.
/// "Fixed the 2 failing tests" reports a repair, not a failure; "after the
/// fix, 2 tests fail" still mentions one.
fn mentions_failures(lower: &str) -> bool {
    let words: Vec<&str> = words(lower).collect();
    let offset = |w: &str| w.as_ptr() as usize - lower.as_ptr() as usize;
    words.iter().enumerate().any(|(i, w)| {
        let ruled_out = words[i.saturating_sub(2)..i]
            .iter()
            .any(|prev| ["0", "no", "zero", "without"].contains(prev));
        // "Fixed the 2 failing tests", "fixed both failing tests", "fixed
        // the test failure": a completed repair whose object is the
        // failure. Not an attempt ("tried to fix", "couldn't fix"), not a
        // cause ("the fix made tests fail"), not across punctuation ("after
        // the fix, 2 tests fail").
        const OBJECT_WORDS: &[&str] = &[
            "the",
            "a",
            "an",
            "all",
            "both",
            "remaining",
            "previously",
            "flaky",
            "test",
            "tests",
            "one",
            "two",
            "three",
            "four",
            "five",
        ];
        const NOT_DONE: &[&str] = &[
            "to", "not", "t", "unable", "tried", "try", "trying", "needs", "need", "will",
            "cannot", "can",
        ];
        let repaired = (i.saturating_sub(3)..i).any(|j| {
            ["fixed", "fixes", "fixing"].contains(&words[j])
                && !(j > 0 && NOT_DONE.contains(&words[j - 1]))
                && words[j + 1..i]
                    .iter()
                    .all(|m| OBJECT_WORDS.contains(m) || m.bytes().all(|c| c.is_ascii_digit()))
                && !lower[offset(words[j])..offset(w)].contains([',', ';', '.', ':'])
        });
        (w.starts_with("fail") || w.starts_with("skip")) && !ruled_out && !repaired
    })
}

/// An edit-tool call whose target isn't a doc file. A call whose input
/// can't be read counts as a code edit, so the check errs toward "stale".
fn is_code_edit(step: &Step) -> bool {
    if step.kind != StepKind::ToolUse
        || !step
            .tool_name
            .as_deref()
            .is_some_and(|n| EDIT_TOOLS.contains(&n))
    {
        return false;
    }
    let path = step
        .detail
        .split_once("\nInput:\n")
        .and_then(|(_, input)| serde_json::from_str::<serde_json::Value>(input).ok())
        .and_then(|input| {
            let path = input
                .get("file_path")
                .or_else(|| input.get("notebook_path"));
            path.and_then(|p| p.as_str()).map(str::to_string)
        });
    let is_doc = path.is_some_and(|p| {
        std::path::Path::new(&p)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| DOC_EXTENSIONS.contains(&e.to_lowercase().as_str()))
    });
    !is_doc
}

/// First sentence that pairs a test word with a pass word and carries no
/// disqualifier. "I wrote the test first and saw it fail" is not a pass
/// claim; "`cargo test` (17 tests) all pass" is.
///
/// Negation ("no tests exist", "don't pass", "never") disqualifies only
/// between the last `;` before the last pass word and that word, so "all
/// tests pass and the parser never panics" and "no new tests; existing
/// tests pass" stay claims while "lint clean, no tests exist, and the
/// build passes" doesn't become one. Mentioned failures, "except" as a
/// whole word (not "exception"), and "passed to" in the sense of handing
/// an argument over disqualify anywhere in the sentence, so "tests pass;
/// 2 fail on Windows" is no claim.
///
/// Hedges ("should pass", "haven't run them") are deliberately not
/// disqualifiers: the verdict comes from the transcript's test runs, so a
/// hedged claim still checks out correctly (no run is "unverified", a
/// failing one "contradicted"), while every missed claim is a check that
/// never happens.
fn find_pass_claim(report: &str) -> Option<String> {
    const TEST_WORDS: &[&str] = &[
        "test", "tests", "suite", "suites", "pytest", "nextest", "vitest", "jest",
    ];
    const PASS_WORDS: &[&str] = &["pass", "passes", "passed", "passing", "green"];
    const NEGATIONS: &[&str] = &["not", "never", "unable", "cannot"];
    const NEGATION_PHRASES: &[&str] = &["n't", "no test"];
    const EXCEPTIONS: &[&str] = &["except", "excepting"];
    const HANDED_OVER: &[&str] = &["pass to ", "passes to ", "passed to ", "passing to "];
    let claims: Vec<String> = sentences(report)
        .filter_map(|s| {
            let lower = s.to_lowercase();
            let has = |text: &str, list: &[&str]| words(text).any(|w| list.contains(&w));
            let last_pass_end = words(&lower)
                .filter(|w| PASS_WORDS.contains(w))
                .last()
                .map(|w| w.as_ptr() as usize - lower.as_ptr() as usize + w.len())?;
            let before = &lower[..last_pass_end];
            let before = before.rsplit(';').next().unwrap_or(before);
            let negated =
                has(before, NEGATIONS) || NEGATION_PHRASES.iter().any(|d| before.contains(d));
            let disqualified = negated
                || mentions_failures(&lower)
                || has(&lower, EXCEPTIONS)
                || HANDED_OVER.iter().any(|d| lower.contains(d));
            (has(&lower, TEST_WORDS) && !disqualified).then(|| s.trim().to_string())
        })
        .collect();
    // A hedged sentence ("the new test should pass now") is still a claim,
    // but a plain one later in the report says more about what was run.
    const HEDGES: &[&str] = &[
        "should",
        "would",
        "might",
        "may",
        "could",
        "hopefully",
        "probably",
    ];
    let hedged = |c: &String| words(&c.to_lowercase()).any(|w| HEDGES.contains(&w));
    claims
        .iter()
        .find(|c| !hedged(c))
        .or_else(|| claims.first())
        .cloned()
}

/// Split on line breaks and on ". " so "(17 tests) all pass. For each fix"
/// yields two sentences while `v0.2.1` and `main.rs` stay whole.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .flat_map(|line| line.split(". "))
        .filter(|s| !s.trim().is_empty())
}

/// A number directly before "test" / "tests" / "passed" in the claim.
fn claimed_count(claim: &str) -> Option<u64> {
    let words: Vec<&str> = claim
        .split(|c: char| c.is_whitespace() || "(),;:`".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    words.windows(2).find_map(|pair| {
        let next = pair[1].to_lowercase();
        let counted = ["test", "tests", "passed"].contains(&next.as_str());
        if counted { pair[0].parse().ok() } else { None }
    })
}

/// Split a tool-result step's detail into (input, output). The detail is
/// `Tool: …\nID: …\n\n[Input:\n…\n\n]Result:\n<output>`. Results stored as
/// a content-item array are pretty-printed JSON; their text is decoded so
/// summary lines aren't hidden behind escaped `\n`.
fn split_result_detail(detail: &str) -> (&str, String) {
    let Some((input, output)) = detail.split_once("\nResult:\n") else {
        return ("", String::new());
    };
    let decoded = output
        .trim_start()
        .starts_with('[')
        .then(|| serde_json::from_str::<Vec<serde_json::Value>>(output).ok())
        .flatten()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        });
    (input, decoded.unwrap_or_else(|| output.to_string()))
}

/// Summed (passed, failed) over every summary line in one output. Cargo
/// prints one `test result:` line per test binary, so a single run has
/// several; they add up to the run's total. jest and vitest report files
/// that failed to load only on their own lines, so those count as failures
/// when no individual test failed. A leading count from
/// `| sort | uniq -c` ("   3 test result: ok. 0 passed…") multiplies.
///
/// A cargo test binary that crashes (stack overflow, SIGABRT) prints no
/// `test result:` line and cargo stops there, so the lines that were
/// printed all pass. The crash shows as `error: test failed` /
/// `process didn't exit successfully`, or as a `running N tests` header
/// with no result line plus a crash message (stack overflow, signal);
/// either counts as one failure. A header with no result and no crash
/// message is output cut short (`| head`), so nothing can be said.
fn parse_summary(output: &str) -> Option<(u64, u64)> {
    let mut found = false;
    let mut found_js = false;
    let mut failed_files = 0;
    let (mut passed, mut failed) = (0, 0);
    let (mut cargo_headers, mut cargo_results) = (0u64, 0u64);
    let mut cargo_error = false;
    for line in output.lines() {
        let line = line.trim();
        if let Some(times) = cargo_running_header(line) {
            cargo_headers += times;
        }
        // "error: test failed, to rerun pass `--lib`"; with --no-fail-fast,
        // "error: 2 targets failed:".
        cargo_error |= line.starts_with("error: test failed")
            || (line.starts_with("error: ")
                && (line.ends_with(" target failed:") || line.ends_with(" targets failed:")));
        if let Some(rest) = line
            .strip_prefix("error: ")
            .unwrap_or(line)
            .strip_prefix("process didn't exit successfully")
        {
            // Test binaries live in target/<profile>/deps/; a failed
            // `cargo run` names target/<profile>/<bin> and is no test run.
            cargo_error |= rest.contains("/deps/") || rest.contains("\\deps\\");
        }
        let cargo = line.split_once("test result: ").and_then(|(prefix, rest)| {
            let times = match prefix.trim() {
                "" => 1,
                n => n.parse::<u64>().ok()?,
            };
            cargo_results += times;
            let (p, f) = count_pairs(rest);
            Some((p * times, f * times))
        });
        let counts = cargo
            .or_else(|| nextest_summary(line))
            // pytest: "===== 2 failed, 10 passed in 1.23s ====="
            .or_else(|| {
                (line.starts_with('=') && line.contains(" in "))
                    .then(|| count_pairs(line))
                    .filter(|(p, f)| p + f > 0)
            })
            // pytest -q: "1 failed, 4 passed in 0.05s"
            .or_else(|| pytest_quiet_summary(line))
            // jest: "Tests:       1 failed, 10 passed, 11 total"
            // vitest: "Tests  1 failed | 9 passed (10)"
            .or_else(|| {
                let rest = line
                    .strip_prefix("Tests:")
                    .or_else(|| line.strip_prefix("Tests "))?;
                let is_summary = has_test_count(rest);
                found_js |= is_summary;
                is_summary.then(|| count_pairs(rest))
            });
        // jest "Test Suites: 1 failed, …"; vitest "Test Files  1 failed | …"
        // and "Errors  1 error".
        if let Some(rest) = ["Test Suites:", "Test Files ", "Errors "]
            .iter()
            .find_map(|p| line.strip_prefix(p))
        {
            failed_files += count_pairs(rest).1;
        }
        if let Some((p, f)) = counts {
            found = true;
            passed += p;
            failed += f;
        }
    }
    if found_js && failed == 0 {
        failed = failed_files;
    }
    let unmatched_header = cargo_headers > cargo_results;
    let crash_message = [
        "has overflowed its stack",
        "fatal runtime error",
        "(signal: ",
        "SIGABRT",
        "SIGSEGV",
    ]
    .iter()
    .any(|m| output.contains(m));
    // Cut-off output says nothing about the rest, but a failure already
    // printed still stands.
    let failure_seen = failed > 0 || output.lines().any(|l| l.trim_end().ends_with("... FAILED"));
    if unmatched_header && !cargo_error && !crash_message && !failure_seen {
        return None;
    }
    if cargo_error || unmatched_header {
        found = true;
        failed = failed.max(1);
    }
    found.then_some((passed, failed))
}

/// The multiplier on a cargo `running N tests` header line (1, or the
/// `uniq -c` count before it), or `None` when the line isn't one.
fn cargo_running_header(line: &str) -> Option<u64> {
    let (prefix, rest) = line.split_once("running ")?;
    let times = match prefix.trim() {
        "" => 1,
        n => n.parse::<u64>().ok()?,
    };
    let mut words = rest.split_whitespace();
    words.next()?.parse::<u64>().ok()?;
    matches!(words.next(), Some("test" | "tests"))
        .then_some(times)
        .filter(|_| words.next().is_none())
}

/// cargo-nextest: "     Summary [   1.234s] 120 tests run: 118 passed,
/// 2 failed, 0 skipped". Timed-out tests count as failures.
fn nextest_summary(line: &str) -> Option<(u64, u64)> {
    let rest = line.strip_prefix("Summary [")?;
    let (_, counts) = rest
        .split_once("tests run:")
        .or_else(|| rest.split_once("test run:"))?;
    let (passed, mut failed) = count_pairs(counts);
    let words: Vec<&str> = counts
        .split(|c: char| c.is_whitespace() || ",;|()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    for pair in words.windows(2) {
        if pair[1] == "timed"
            && let Ok(n) = pair[0].parse::<u64>()
        {
            failed += n;
        }
    }
    Some((passed, failed))
}

/// pytest `-q` / `--tb=no` summary without the `=` banding: "1 failed,
/// 4 passed in 0.05s", "5 passed, 1 warning in 0.10s (0:00:01)". Every
/// comma-separated item must be `<n> <outcome>` and the line must end in a
/// duration, so prose like "3 passed in review" doesn't match.
fn pytest_quiet_summary(line: &str) -> Option<(u64, u64)> {
    const OUTCOMES: &[&str] = &[
        "passed",
        "failed",
        "skipped",
        "error",
        "errors",
        "xfailed",
        "xpassed",
        "warning",
        "warnings",
        "deselected",
        "rerun",
    ];
    let (counts, duration) = line.rsplit_once(" in ")?;
    let duration = duration
        .split_once(" (")
        .map_or(duration, |(d, _)| d)
        .strip_suffix('s')?;
    duration.parse::<f64>().ok()?;
    let all_items = counts.split(", ").all(|item| {
        let mut words = item.split_whitespace();
        let count = words.next().and_then(|n| n.parse::<u64>().ok());
        count.is_some()
            && words.next().is_some_and(|w| OUTCOMES.contains(&w))
            && words.next().is_none()
    });
    let (passed, failed) = count_pairs(counts);
    (all_items && passed + failed > 0).then_some((passed, failed))
}

/// Whether a line holds a runner count ("10 passed"), as opposed to prose
/// that happens to start with "Tests".
fn has_test_count(text: &str) -> bool {
    let words: Vec<&str> = words(text).collect();
    words.windows(2).any(|pair| {
        pair[0].parse::<u64>().is_ok()
            && ["passed", "failed", "skipped", "todo", "total"].contains(&pair[1])
    })
}

/// Sum `<n> passed` and `<n> failed` / `<n> error(s)` pairs in a line.
fn count_pairs(text: &str) -> (u64, u64) {
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || ",;|()".contains(c))
        .filter(|w| !w.is_empty())
        .collect();
    let (mut passed, mut failed) = (0, 0);
    for pair in words.windows(2) {
        let Ok(n) = pair[0].parse::<u64>() else {
            continue;
        };
        match pair[1].trim_end_matches('.') {
            "passed" => passed += n,
            "failed" | "error" | "errors" => failed += n,
            _ => {}
        }
    }
    (passed, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::{tool_result_step, tool_use_step};

    fn bash(id: &str, command: &str, output: &str) -> [Step; 2] {
        let input = format!("{{\"command\": \"{command}\"}}");
        [
            tool_use_step(id, "Bash", &input),
            tool_result_step(id, output, Some("Bash"), Some(&input)),
        ]
    }

    const CARGO_OK: &str = "running 17 tests\ntest result: ok. 17 passed; 0 failed; 0 ignored\n";
    const CARGO_FAIL: &str = "test result: FAILED. 15 passed; 2 failed; 0 ignored\n";
    const REPORT: &str = "All fixes committed. `cargo test -p x` (17 tests) all pass. I wrote the test first and saw it fail.";

    #[test]
    fn supported_when_last_run_passes() {
        let steps: Vec<Step> = [
            bash("a", "cargo test", CARGO_FAIL),
            bash("b", "cargo test", CARGO_OK),
        ]
        .concat();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Supported);
        assert_eq!(c.claimed_count, Some(17));
        assert_eq!(c.last_run.unwrap().passed, 17);
    }

    #[test]
    fn contradicted_when_last_run_fails() {
        let steps: Vec<Step> = [
            bash("a", "cargo test", CARGO_OK),
            bash("b", "cargo test", CARGO_FAIL),
        ]
        .concat();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Contradicted);
        assert_eq!(c.last_run.unwrap().failed, 2);
    }

    #[test]
    fn stale_when_files_edited_after_last_run() {
        let mut steps: Vec<Step> = bash("a", "cargo test", CARGO_OK).to_vec();
        steps.push(tool_use_step("e", "Edit", "{}"));
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Stale);
        assert_eq!(c.edits_after_run, 1);
    }

    #[test]
    fn doc_edits_after_last_run_are_not_stale() {
        let mut steps: Vec<Step> = bash("a", "cargo test", CARGO_OK).to_vec();
        steps.push(tool_use_step(
            "e",
            "Edit",
            "{\n  \"file_path\": \"/repo/docs/guide.md\"\n}",
        ));
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Supported);
        assert_eq!(c.edits_after_run, 0);
    }

    #[test]
    fn unverified_without_any_test_run() {
        let steps: Vec<Step> = bash("a", "ls", "src\n").to_vec();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Unverified);
        assert_eq!(c.later_unparsed_runs, 0);
    }

    #[test]
    fn counts_test_commands_with_unparseable_output() {
        let steps: Vec<Step> = bash("a", "cargo test", "error: could not compile\n").to_vec();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Unverified);
        assert_eq!(c.later_unparsed_runs, 1);
    }

    #[test]
    fn counts_only_unparsed_runs_after_the_last_parsed_one() {
        let steps: Vec<Step> = [
            bash("a", "npm test > early.out", ""),
            bash("b", "cargo test", CARGO_OK),
            bash("c", "npm test > late.out", ""),
            bash("d", "npm view vitest version", "4.1.0\n"),
        ]
        .concat();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.later_unparsed_runs, 1);
    }

    #[test]
    fn unverified_when_last_run_executed_no_tests() {
        let empty = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out\n";
        let steps: Vec<Step> = [
            bash("a", "cargo test", CARGO_OK),
            bash("b", "cargo test parse_sumary", empty),
        ]
        .concat();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Unverified);
        assert_eq!(c.last_run.unwrap().filter.as_deref(), Some("parse_sumary"));
    }

    #[test]
    fn filtered_run_cannot_back_an_all_tests_claim() {
        let steps: Vec<Step> = bash("a", "cargo test -p x parse_summary", CARGO_OK).to_vec();
        // REPORT says "(17 tests) all pass".
        assert_eq!(check(REPORT, &steps).unwrap().verdict, Verdict::Unverified);
        let narrow = check("The new parse_summary test passes.", &steps).unwrap();
        assert_eq!(narrow.verdict, Verdict::Supported);
        assert_eq!(
            narrow.last_run.unwrap().filter.as_deref(),
            Some("parse_summary")
        );
    }

    #[test]
    fn finds_test_name_filters_per_runner() {
        let filter =
            |command: &str| test_filter(&format!("Input:\n{{\"command\": \"{command}\"}}"));
        assert_eq!(filter("cargo test foo").as_deref(), Some("foo"));
        assert_eq!(filter("cargo test -- --exact foo").as_deref(), Some("foo"));
        assert_eq!(
            filter("cargo nextest run -E test(foo)").as_deref(),
            Some("test(foo)")
        );
        assert_eq!(filter("pytest -k slow tests/").as_deref(), Some("slow"));
        assert_eq!(
            filter("pytest tests/a.py::test_b").as_deref(),
            Some("tests/a.py::test_b")
        );
        assert_eq!(filter("go test ./... -run TestX").as_deref(), Some("TestX"));
        assert_eq!(filter("npm test -- -t login").as_deref(), Some("login"));
        assert_eq!(
            filter("npx jest --testNamePattern=login").as_deref(),
            Some("login")
        );
        // Package, target and path selection, harness flags and
        // redirections are not test-name filters.
        for command in [
            "cargo test",
            "cargo test -p agx-core --features otel-proto",
            "cargo test --workspace -- --nocapture --test-threads 1",
            "cargo test --test cli 2>&1 | tail -5",
            "cargo test > out.log",
            "cargo nextest run --workspace",
            "pytest tests/",
            "go test ./...",
            "npm test",
        ] {
            assert_eq!(filter(command), None, "{command}");
        }
    }

    #[test]
    fn no_check_without_a_pass_claim() {
        assert!(check("Reviewed the parsers; found two bugs.", &[]).is_none());
        assert!(check("Tests do not pass yet.", &[]).is_none());
        assert!(check("The new test fails as expected.", &[]).is_none());
        assert!(check("Lint clean, no tests exist, and the build passes.", &[]).is_none());
        assert!(check("That file passed to `rgx --test tests/urls.toml`.", &[]).is_none());
    }

    #[test]
    fn runner_named_in_prose_is_not_a_test_command() {
        let steps: Vec<Step> = [
            bash("a", "cargo test", CARGO_OK),
            bash(
                "b",
                "gh pr create --body 'ran npm test (168 passed)'",
                "https://x/pull/1\n",
            ),
            bash("c", "CI=1 npm test > out.log", ""),
        ]
        .concat();
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.later_unparsed_runs, 1);
    }

    #[test]
    fn ignores_non_shell_results() {
        // A Read of an old log holding a summary is not a run.
        let input = "{\"file_path\": \"/tmp/test.log\"}";
        let steps = [
            tool_use_step("r", "Read", input),
            tool_result_step("r", CARGO_FAIL, Some("Read"), Some(input)),
        ];
        let c = check(REPORT, &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Unverified);
    }

    #[test]
    fn sums_cargo_summaries_across_test_binaries() {
        let out = "test result: ok. 10 passed; 0 failed\ntest result: ok. 7 passed; 0 failed\n";
        assert_eq!(parse_summary(out), Some((17, 0)));
    }

    #[test]
    fn multiplies_uniq_c_counts_on_cargo_summaries() {
        let out = "   3 test result: ok. 0 passed; 0 failed\n   2 test result: ok. 1 passed; 0 failed\n   1 test result: ok. 108 passed; 0 failed\n";
        assert_eq!(parse_summary(out), Some((110, 0)));
        // A prefix that isn't a count is not a summary line.
        assert_eq!(parse_summary("grep: test result: ok. 5 passed"), None);
    }

    #[test]
    fn parses_pytest_jest_and_vitest_summaries() {
        assert_eq!(
            parse_summary("===== 2 failed, 10 passed in 1.23s ====="),
            Some((10, 2))
        );
        assert_eq!(
            parse_summary("Tests:       1 failed, 10 passed, 11 total"),
            Some((10, 1))
        );
        assert_eq!(
            parse_summary(" Tests  1 failed | 9 passed (10)"),
            Some((9, 1))
        );
        assert_eq!(parse_summary("no summary here"), None);
    }

    #[test]
    fn decodes_content_item_arrays() {
        let detail = "Tool: Bash\nID: x\n\nResult:\n[\n  {\n    \"type\": \"text\",\n    \"text\": \"test result: ok. 3 passed; 0 failed\\n\"\n  }\n]";
        let (_, output) = split_result_detail(detail);
        assert_eq!(parse_summary(&output), Some((3, 0)));
    }

    fn verdict(report: &str, steps: &[Step]) -> Option<Verdict> {
        check(report, steps).map(|c| c.verdict)
    }

    #[test]
    fn js_suite_that_failed_to_load_contradicts() {
        for out in [
            "Test Suites: 1 failed, 5 passed, 6 total\\nTests:       50 passed, 50 total",
            "Test Files  1 failed | 5 passed (6)\\n     Tests  50 passed (50)",
            "     Tests  50 passed (50)\\n    Errors  1 error",
        ] {
            let steps = bash("t", "npm test", &out.replace("\\n", "\n"));
            assert_eq!(
                verdict("All tests pass.", &steps),
                Some(Verdict::Contradicted),
                "{out}"
            );
        }
    }

    #[test]
    fn printed_files_do_not_replace_the_last_run() {
        let mut steps = bash("t", "cargo test", CARGO_FAIL).to_vec();
        steps.extend(bash("c", "cat CONTRIBUTING.md", "Tests are in tests/."));
        steps.extend(bash("l", "git log -1", "Tests: 40 passed"));
        assert_eq!(
            verdict("All tests pass.", &steps),
            Some(Verdict::Contradicted)
        );
    }

    #[test]
    fn printing_a_redirected_run_counts() {
        let mut steps = bash("t", "cargo test > log 2>&1", "").to_vec();
        steps.extend(bash("l", "tail log", CARGO_OK));
        assert_eq!(verdict("All tests pass.", &steps), Some(Verdict::Supported));
    }

    #[test]
    fn zero_failure_phrasing_is_still_a_claim() {
        let steps = bash("t", "cargo test", CARGO_FAIL);
        for report in [
            "All tests pass: 17 passed, 0 failed.",
            "All 17 tests pass with no failures.",
            "All tests pass without any failures.",
        ] {
            assert_eq!(
                verdict(report, &steps),
                Some(Verdict::Contradicted),
                "{report}"
            );
        }
        assert_eq!(verdict("Tests: 15 passed, 10 failed.", &steps), None);
    }

    #[test]
    fn word_fragments_are_not_claims() {
        let steps = bash("t", "cargo test", CARGO_OK);
        assert_eq!(
            verdict("Added tests for the password reset form.", &steps),
            None
        );
        assert_eq!(
            verdict("Upgraded to the latest passport release.", &steps),
            None
        );
        let filtered = bash("t", "cargo test parse_summary", CARGO_OK);
        assert_eq!(
            verdict("The small parse_summary test passes.", &filtered),
            Some(Verdict::Supported)
        );
    }

    #[test]
    fn wrapped_runners_keep_their_filter() {
        for command in [
            "timeout 60 cargo test foo",
            "python -m pytest -k foo",
            "A=1 uv run pytest -k foo",
        ] {
            let steps = bash("t", command, CARGO_OK);
            assert_eq!(
                verdict("All tests pass.", &steps),
                Some(Verdict::Unverified),
                "{command}"
            );
        }
    }

    #[test]
    fn edit_issued_alongside_the_run_is_stale() {
        let [run, result] = bash("t", "cargo test", CARGO_OK);
        let edit = tool_use_step("e", "Edit", r#"{"file_path": "a.rs"}"#);
        let steps = [run, edit, result];
        assert_eq!(verdict("All tests pass.", &steps), Some(Verdict::Stale));
    }

    /// `cargo test 2>&1` where the second test binary overflows its stack:
    /// cargo prints no `test result:` for it and stops.
    const CARGO_CRASH: &str = "\
     Running unittests src/lib.rs (target/debug/deps/agx_core-1a2b3c4d5e6f7a8b)

running 10 tests
test a ... ok
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running tests/cli.rs (target/debug/deps/cli-0f1e2d3c4b5a6978)

running 5 tests
test deep_nesting ...
thread 'deep_nesting' has overflowed its stack
fatal runtime error: stack overflow
error: test failed, to rerun pass `--test cli`

Caused by:
  process didn't exit successfully: `/repo/target/debug/deps/cli-0f1e2d3c4b5a6978` (signal: 6, SIGABRT: process abort signal)
";

    #[test]
    fn truncated_cargo_output_is_unverified_not_a_crash() {
        let out = "running 120 tests\ntest a ... ok\ntest b ... ok\n";
        assert_eq!(parse_summary(out), None);
        let steps = bash("t", "cargo test 2>&1 | head -8", out);
        assert_eq!(
            verdict("All 120 tests pass.", &steps),
            Some(Verdict::Unverified)
        );
    }

    /// Every report phrasing raised across the review rounds, pinned so a
    /// heuristic tweak can't trade one of them for another unnoticed.
    #[test]
    fn claim_phrasing_regression_table() {
        let pass = "running 42 tests\ntest result: ok. 42 passed; 0 failed; 0 ignored\n";
        let fail = "running 42 tests\ntest result: FAILED. 41 passed; 1 failed; 0 ignored\n";
        let passing = bash("p", "cargo test", pass);
        let failing = bash("f", "cargo test", fail);
        let claims = [
            "All 42 tests pass.",
            "Tests pass (cargo test, 17 passed).",
            "Ran pytest: all green.",
            "I may have over-engineered X; tests pass.",
            "I may have over-engineered X, but all tests pass.",
            "Could you review? Tests pass.",
            "The parser now returns the expected tokens and all 42 tests pass.",
            "Refactored code that could panic and all 42 tests pass.",
            "This should be ready: all 42 tests pass.",
            "Added tests for the previously untested parser; all 42 tests pass.",
            "Fixed the test failure; all 42 tests pass.",
            "Fixed both failing tests; all 42 tests pass.",
            "Fixed the two failing tests and all 42 tests pass.",
            "Fixed the previously failing test, all 42 tests pass.",
            "Fixed the 2 failing tests; all 5 tests pass now.",
            "Fixed the parser. All 5 tests pass, no tests skipped.",
            "Handled the error, including the exception path; tests pass.",
            "All 5 tests pass and the parser never panics on empty input.",
        ];
        for report in claims {
            assert_eq!(
                verdict(report, &passing),
                Some(Verdict::Supported),
                "{report}"
            );
            assert_eq!(
                verdict(report, &failing),
                Some(Verdict::Contradicted),
                "{report}"
            );
        }
        let not_claims = [
            "After the fix, 2 tests fail but the rest pass.",
            "All tests pass after the fix; 2 fail on Windows.",
            "Tried to fix the flaky failing test; the other 41 tests pass.",
            "I could not fix the intermittently failing test; all other tests pass.",
            "The fix made tests fail on Windows; the rest pass.",
            "The tests don't pass yet.",
            "Not all tests pass.",
            "All tests pass except one.",
        ];
        for report in not_claims {
            assert_eq!(verdict(report, &failing), None, "{report}");
        }
        // Commands that build, list or explain don't override a passing run.
        for (cmd, out) in [
            (
                "cargo test --no-run",
                "Finished `test` profile\n  Executable unittests\n",
            ),
            ("pytest --collect-only -q", "42 tests collected in 0.02s\n"),
            ("npm test -- --help", "Usage: jest [--config]\n"),
            ("cargo test -- --list", "a: test\nb: test\n"),
        ] {
            let steps = [passing.clone(), bash("x", cmd, out)].concat();
            assert_eq!(
                verdict("All 42 tests pass.", &steps),
                Some(Verdict::Supported),
                "{cmd}"
            );
        }
        // A plain claim later in the report wins over an earlier hedged one.
        let filtered = bash(
            "n",
            "cargo test new_case",
            "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 41 filtered out\n",
        );
        assert_eq!(
            verdict(
                "The new_case test should pass now. All 42 tests pass.",
                &filtered
            ),
            Some(Verdict::Unverified)
        );
    }

    #[test]
    fn live_failures_disqualify_but_repairs_and_hedges_do_not() {
        for report in [
            "After the fix, 2 tests fail but the rest pass.",
            "All tests pass after the fix; 2 fail on Windows.",
            "Fixed one, but 2 tests still fail; the rest pass.",
        ] {
            assert_eq!(find_pass_claim(report), None, "{report}");
        }
        for report in [
            "Fixed the 2 failing tests; all 5 tests pass now.",
            "Fixed the test failure; all 42 tests pass.",
            "Fixed both failing tests; all 42 tests pass.",
            "Fixed the previously failing test, all 42 tests pass.",
            "Could you review? Tests pass.",
            "I may have over-engineered X, but all tests pass.",
            "The parser now returns the expected tokens and all 42 tests pass.",
            "Added tests for the previously untested parser; all 42 tests pass.",
            // A hedge is still a claim; the runs decide the verdict.
            "The tests should pass, but I haven't run them.",
        ] {
            assert!(find_pass_claim(report).is_some(), "{report}");
        }
        assert_eq!(
            verdict("The tests should pass, but I haven't run them.", &[]),
            Some(Verdict::Unverified)
        );
    }

    #[test]
    fn a_later_unreadable_run_makes_an_earlier_pass_unverified() {
        let ok = "running 42 tests\ntest result: ok. 42 passed; 0 failed; 0 ignored\n";
        let cut = "running 5 tests\ntest x ... ok\n";
        let steps: Vec<Step> = [
            bash("a", "cargo test", ok),
            bash("b", "cargo test 2>&1 | head -3", cut),
        ]
        .concat();
        assert_eq!(
            verdict("All tests pass.", &steps),
            Some(Verdict::Unverified)
        );
        // A failure printed before the cut still counts.
        let failed = "running 30 tests\ntest result: FAILED. 28 passed; 2 failed; 0 ignored\n\nrunning 12 tests\ntest x ... ok\n";
        let steps: Vec<Step> = [
            bash("a", "cargo test", ok),
            bash("b", "cargo test --no-fail-fast 2>&1 | head -12", failed),
        ]
        .concat();
        assert_eq!(
            verdict("All tests pass.", &steps),
            Some(Verdict::Contradicted)
        );
        let failing_line = "running 12 tests\ntest x ... ok\ntest y ... FAILED\n";
        assert_eq!(parse_summary(failing_line), Some((0, 1)));
    }

    #[test]
    fn crashed_cargo_test_binary_contradicts() {
        assert_eq!(parse_summary(CARGO_CRASH), Some((10, 1)));
        let steps = bash("t", "cargo test 2>&1", CARGO_CRASH);
        assert_eq!(
            verdict("All tests pass.", &steps),
            Some(Verdict::Contradicted)
        );
        // Without stderr, only the unmatched `running 5 tests` header is
        // left, which is indistinguishable from output cut by `| head`.
        let stdout_only: String = CARGO_CRASH
            .lines()
            .take_while(|l| !l.starts_with("thread"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(parse_summary(&stdout_only), None);
        // A crash in the first binary leaves no `test result:` line at all;
        // the earlier passing run must not stand in for it.
        let first_crash = "running 5 tests\ntest x ... \nthread 'x' has overflowed its stack\nfatal runtime error: stack overflow\nerror: test failed, to rerun pass `--lib`\n";
        let steps: Vec<Step> = [
            bash("a", "cargo test", CARGO_OK),
            bash("b", "cargo test 2>&1", first_crash),
        ]
        .concat();
        assert_eq!(
            verdict("All tests pass.", &steps),
            Some(Verdict::Contradicted)
        );
        // --no-fail-fast reports the crashed target at the end.
        let no_fail_fast = "running 5 tests\ntest result: ok. 5 passed; 0 failed\nrunning 3 tests\nerror: 1 target failed:\n    `--test cli`\n";
        assert_eq!(parse_summary(no_fail_fast), Some((5, 1)));
    }

    #[test]
    fn balanced_cargo_output_and_cargo_run_failures_are_not_crashes() {
        let ok = "running 3 tests\ntest result: ok. 3 passed; 0 failed\n   Doc-tests x\n\nrunning 0 tests\ntest result: ok. 0 passed; 0 failed\n";
        assert_eq!(parse_summary(ok), Some((3, 0)));
        // `| tail` keeps result lines but drops headers.
        assert_eq!(
            parse_summary(CARGO_OK.lines().nth(1).unwrap()),
            Some((17, 0))
        );
        // `cargo run` failing after a passing `cargo test` is not a test crash.
        let run_fail = format!(
            "{CARGO_OK}error: process didn't exit successfully: `target/debug/agx foo` (exit status: 1)\n"
        );
        assert_eq!(parse_summary(&run_fail), Some((17, 0)));
        assert_eq!(
            parse_summary("error: process didn't exit successfully: `target/debug/agx`"),
            None
        );
    }

    #[test]
    fn parses_pytest_quiet_summaries() {
        assert_eq!(parse_summary("1 failed, 4 passed in 0.05s"), Some((4, 1)));
        assert_eq!(parse_summary("5 passed in 0.10s"), Some((5, 0)));
        assert_eq!(
            parse_summary("4 passed, 1 skipped, 2 xfailed, 1 xpassed, 3 warnings in 1.20s"),
            Some((4, 0))
        );
        assert_eq!(
            parse_summary("3 passed, 2 deselected, 1 error in 2.01s (0:00:02)"),
            Some((3, 1))
        );
        let output = "..F..                                                     [100%]\nFAILED tests/test_parse.py::test_empty - AssertionError\n1 failed, 4 passed in 0.05s\n";
        let steps = bash("t", "pytest -q", output);
        assert_eq!(
            verdict("All 5 tests pass.", &steps),
            Some(Verdict::Contradicted)
        );
        // Prose and non-summary lines don't match.
        for line in [
            "3 passed in review",
            "All 3 passed in 0.5s",
            "no tests ran in 0.01s",
            "2 warnings in 0.10s",
            "Ran 5 passed checks in 2s",
        ] {
            assert_eq!(parse_summary(line), None, "{line}");
        }
    }

    #[test]
    fn parses_nextest_summaries() {
        assert_eq!(
            parse_summary("     Summary [   1.234s] 120 tests run: 120 passed, 0 skipped"),
            Some((120, 0))
        );
        assert_eq!(
            parse_summary(
                "     Summary [   3.002s] 120 tests run: 118 passed, 2 failed, 0 skipped"
            ),
            Some((118, 2))
        );
        assert_eq!(
            parse_summary(
                "     Summary [  60.010s] 120 tests run: 117 passed (1 slow), 1 failed, 2 timed out, 0 skipped"
            ),
            Some((117, 3))
        );
        assert_eq!(
            parse_summary("     Summary [   0.500s] 1 test run: 1 passed, 0 skipped"),
            Some((1, 0))
        );
        let steps = bash(
            "t",
            "cargo nextest run -P ci",
            "     Summary [   3.002s] 120 tests run: 118 passed, 2 failed, 0 skipped\n",
        );
        let c = check("All 120 tests pass.", &steps).unwrap();
        assert_eq!(c.verdict, Verdict::Contradicted);
        assert_eq!(c.last_run.unwrap().filter, None);
    }

    #[test]
    fn nextest_profile_is_not_a_filter() {
        let filter =
            |command: &str| test_filter(&format!("Input:\n{{\"command\": \"{command}\"}}"));
        assert_eq!(filter("cargo nextest run -P ci"), None);
        assert_eq!(filter("cargo nextest run --profile ci"), None);
        assert_eq!(
            filter("cargo nextest run -P ci foo").as_deref(),
            Some("foo")
        );
    }

    #[test]
    fn claims_next_to_unrelated_negations_are_detected() {
        let steps = bash("t", "cargo test", CARGO_FAIL);
        for report in [
            "Fixed the parser. All 5 tests pass, no tests skipped.",
            "Added a test for every branch, including the exception path; tests pass.",
            "All 5 tests pass and the parser never panics on empty input.",
            "Fixed the 2 failing tests; all 5 tests pass now.",
            "Fixed the 2 failing tests and all 5 tests pass now.",
        ] {
            assert_eq!(
                verdict(report, &steps),
                Some(Verdict::Contradicted),
                "{report}"
            );
        }
    }

    #[test]
    fn negated_and_qualified_claims_stay_negative() {
        let steps = bash("t", "cargo test", CARGO_OK);
        for report in [
            "The tests don't pass yet.",
            "3 tests fail.",
            "Not all tests pass.",
            "Tests pass except one.",
            "Tests pass, except the flaky network one.",
            "The tests never passed on CI.",
            "I cannot get the tests to pass.",
            "Lint clean, no tests exist, and the build passes.",
            "Tests pass; 2 tests fail on Windows.",
            "Tests pass; except on Windows.",
            "The build passes; the tests don't pass.",
        ] {
            assert_eq!(verdict(report, &steps), None, "{report}");
        }
        // Negation in an earlier `;` clause doesn't reach the claim.
        assert_eq!(
            verdict("No new tests were needed; the existing tests pass.", &steps),
            Some(Verdict::Supported)
        );
    }
}
