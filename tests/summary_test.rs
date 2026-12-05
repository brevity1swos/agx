//! End-to-end tests for the `--summary` non-interactive mode.
//!
//! These tests guard against drift between the README's documented output
//! and the actual CLI output. Uses `std::process::Command` directly rather
//! than pulling in `assert_cmd` as a dev-dep.

use std::path::PathBuf;
use std::process::Command;

fn agx_bin() -> PathBuf {
    // `cargo test` sets CARGO_BIN_EXE_<name> for each binary target.
    PathBuf::from(env!("CARGO_BIN_EXE_agx"))
}

fn run_summary(fixture: &str) -> String {
    let output = Command::new(agx_bin())
        .arg("--summary")
        .arg(fixture)
        .output()
        .expect("failed to run agx");
    assert!(
        output.status.success(),
        "agx --summary {fixture} exited with status {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("agx stdout was not UTF-8")
}

#[test]
fn summary_claude_code_fixture_has_expected_shape() {
    let out = run_summary("assets/sample_session.jsonl");
    assert!(
        out.starts_with("Loaded Claude Code session from"),
        "unexpected first line: {out}"
    );
    assert!(
        out.contains("timeline steps:"),
        "no step count line in: {out}"
    );
    assert!(out.contains("user,"), "missing user count in: {out}");
    assert!(
        out.contains("assistant,"),
        "missing assistant count in: {out}"
    );
    assert!(
        out.contains("tool_uses,"),
        "missing tool_uses count in: {out}"
    );
    assert!(
        out.contains("tool_results"),
        "missing tool_results count in: {out}"
    );
    assert!(
        out.contains("First 20:"),
        "missing first-steps header in: {out}"
    );
}

#[test]
fn summary_codex_fixture_detects_format() {
    let out = run_summary("assets/sample_codex_session.jsonl");
    assert!(
        out.starts_with("Loaded Codex CLI session from"),
        "format label drift: {out}"
    );
}

#[test]
fn summary_gemini_fixture_detects_format() {
    let out = run_summary("assets/sample_gemini_session.json");
    assert!(
        out.starts_with("Loaded Gemini CLI session from"),
        "format label drift: {out}"
    );
}

#[test]
fn summary_vercel_ai_fixture_detects_format() {
    let out = run_summary("assets/sample_vercel_ai_session.json");
    assert!(
        out.starts_with("Loaded Vercel AI SDK session from"),
        "format label drift: {out}"
    );
    assert!(out.contains("5 timeline steps"), "step count drift: {out}");
    assert!(out.contains("models: gpt-5"), "model missing: {out}");
    assert!(
        out.contains("300 input tokens, 75 output"),
        "token totals drift: {out}"
    );
}

#[test]
fn summary_langchain_fixture_detects_format() {
    let out = run_summary("assets/sample_langchain_export.json");
    assert!(
        out.starts_with("Loaded LangChain / LangSmith session from"),
        "format label drift: {out}"
    );
    assert!(out.contains("5 timeline steps"), "step count drift: {out}");
    assert!(out.contains("models: gpt-5"), "model missing: {out}");
}

#[test]
fn summary_otel_json_fixture_detects_format() {
    let out = run_summary("assets/sample_otel_json_traces.json");
    assert!(
        out.starts_with("Loaded OpenTelemetry GenAI (JSON) session from"),
        "format label drift: {out}"
    );
    assert!(out.contains("5 timeline steps"), "step count drift: {out}");
    assert!(out.contains("models: gpt-5"), "model missing: {out}");
}

#[test]
fn summary_generic_fixture_detects_format() {
    let out = run_summary("assets/sample_generic_session.json");
    assert!(
        out.starts_with("Loaded Generic conversation session from"),
        "format label drift: {out}"
    );
}

#[test]
fn summary_exit_code_nonzero_on_missing_file() {
    let output = Command::new(agx_bin())
        .arg("--summary")
        .arg("assets/does_not_exist.jsonl")
        .output()
        .expect("failed to run agx");
    assert_eq!(output.status.code(), Some(2), "errors exit 2");
}

#[test]
fn fail_on_errored_gate_exits_one_and_errors_exit_two() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("s.jsonl"),
        concat!(
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c","name":"shell","arguments":"{}"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"exit code: 1"}}"#,
            "\n"
        ),
    )
    .unwrap();
    let code = |path: &std::path::Path| {
        Command::new(agx_bin())
            .args(["corpus", "--fail-on-errored"])
            .arg(path)
            .output()
            .expect("failed to run agx")
            .status
            .code()
    };
    assert_eq!(code(dir.path()), Some(1));
    assert_eq!(code(&dir.path().join("missing")), Some(2));
}

#[test]
fn summary_shows_token_and_cost_lines_when_fixture_has_usage() {
    // The Claude Code fixture is enriched with usage + model on every
    // assistant message (Phase 1.1 / 1.2). Guard against regression:
    // if the enrichment is ever removed or the cost pipeline breaks,
    // these lines disappear and this test fails.
    let out = run_summary("assets/sample_session.jsonl");
    assert!(
        out.contains("input tokens,"),
        "token counters missing from summary: {out}"
    );
    assert!(
        out.contains("models: claude-opus-4-6"),
        "model list missing from summary: {out}"
    );
    assert!(
        out.contains("estimated cost: $"),
        "cost line missing from summary: {out}"
    );
}

#[test]
fn no_cost_flag_suppresses_cost_line_but_keeps_tokens() {
    let output = Command::new(agx_bin())
        .arg("--summary")
        .arg("--no-cost")
        .arg("assets/sample_session.jsonl")
        .output()
        .expect("failed to run agx");
    assert!(output.status.success(), "agx exited non-zero");
    let out = String::from_utf8_lossy(&output.stdout);
    // Cost line MUST be suppressed
    assert!(
        !out.contains("estimated cost"),
        "cost line should be suppressed with --no-cost: {out}"
    );
    // Token counters MUST still be shown
    assert!(
        out.contains("input tokens,"),
        "tokens should still be shown under --no-cost: {out}"
    );
}

#[test]
fn debug_unknowns_runs_without_error_and_prints_to_stderr() {
    let output = Command::new(agx_bin())
        .arg("--debug-unknowns")
        .arg("--summary")
        .arg("assets/sample_session.jsonl")
        .output()
        .expect("failed to run agx");
    assert!(output.status.success(), "agx exited non-zero");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[debug-unknowns]"),
        "debug report not on stderr: {stderr}"
    );
    // stdout should still contain the normal --summary output
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Loaded Claude Code"),
        "summary missing: {stdout}"
    );
}

#[test]
fn session_flags_with_a_subcommand_are_rejected_but_no_cost_is_global() {
    let run = |args: &[&str]| {
        Command::new(agx_bin())
            .args(args)
            .output()
            .expect("failed to run agx")
    };
    let rejected = run(&["--export", "json", "doctor"]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--export"));
    assert!(run(&["--no-cost", "corpus", "assets"]).status.success());
    assert!(run(&["corpus", "assets", "--no-cost"]).status.success());
}

#[test]
fn print_modes_without_a_session_path_error_instead_of_prompting() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(agx_bin())
        .args(["--export", "json"])
        .env("HOME", home.path())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to run agx");
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty(), "stdout must stay clean");
}

#[test]
fn diff_output_escapes_control_characters_in_tool_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("esc.jsonl");
    std::fs::write(
        &path,
        concat!(
            r#"{"type":"assistant","uuid":"a1","parentUuid":null,"message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Ed\u001b]0;PWNED\u0007it","input":{}}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let output = Command::new(agx_bin())
        .arg(&path)
        .arg("--diff")
        .arg("assets/sample_session.jsonl")
        .output()
        .expect("failed to run agx");
    assert!(output.status.success());
    assert!(
        !output.stdout.contains(&0x1b),
        "ESC reached stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}
