//! Format-drift diagnostics: scan a session file and report any entry types
//! or content-item types the typed parsers don't recognize.
//!
//! Used when the `--debug-unknowns` CLI flag is set. The cost is one extra
//! `serde_json::Value` parse per line — only runs with the flag.
//!
//! Output is intentionally terse and machine-greppable: one section per
//! format, sorted alphabetically by tag, with the first three line numbers
//! where each unknown was seen.

use crate::format::Format;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const SAMPLE_LIMIT: usize = 3;

#[derive(Debug, Default)]
pub struct UnknownReport {
    pub format: Option<Format>,
    pub path: PathBuf,
    pub total_lines: usize,
    pub unknown_top_level: BTreeMap<String, Vec<usize>>,
    pub unknown_payload_types: BTreeMap<String, Vec<usize>>,
    pub unknown_content_item_types: BTreeMap<String, Vec<usize>>,
}

impl UnknownReport {
    pub fn is_clean(&self) -> bool {
        self.unknown_top_level.is_empty()
            && self.unknown_payload_types.is_empty()
            && self.unknown_content_item_types.is_empty()
    }

    pub fn print<W: Write>(&self, w: &mut W) -> io::Result<()> {
        let fmt_label = self
            .format
            .map(|f| f.to_string())
            .unwrap_or_else(|| "(unknown)".into());
        writeln!(
            w,
            "[debug-unknowns] format={} path={} lines={}",
            fmt_label,
            self.path.display(),
            self.total_lines
        )?;
        if self.is_clean() {
            writeln!(w, "  no unknown entry types or fields detected")?;
            return Ok(());
        }
        print_section(w, "unknown top-level type", &self.unknown_top_level)?;
        print_section(w, "unknown payload type", &self.unknown_payload_types)?;
        print_section(
            w,
            "unknown content-item type",
            &self.unknown_content_item_types,
        )?;
        Ok(())
    }
}

fn print_section<W: Write>(
    w: &mut W,
    label: &str,
    map: &BTreeMap<String, Vec<usize>>,
) -> io::Result<()> {
    if map.is_empty() {
        return Ok(());
    }
    for (tag, lines) in map {
        writeln!(
            w,
            "  {label}={tag:?} count={} first_lines={:?}",
            lines.len(),
            &lines[..lines.len().min(SAMPLE_LIMIT)]
        )?;
    }
    Ok(())
}

fn record(map: &mut BTreeMap<String, Vec<usize>>, tag: &str, line: usize) {
    map.entry(tag.to_string()).or_default().push(line);
}

pub fn scan(format: Format, path: &Path) -> Result<UnknownReport> {
    let content = crate::timeline::read_lossy(path)
        .with_context(|| format!("reading session file: {}", path.display()))?;
    let mut report = UnknownReport {
        format: Some(format),
        path: path.to_path_buf(),
        ..UnknownReport::default()
    };
    match format {
        Format::ClaudeCode => scan_claude_code(&content, &mut report),
        Format::Codex => scan_codex(&content, &mut report),
        Format::Gemini => scan_gemini(&content, &mut report)?,
        Format::Generic => scan_generic(&content, &mut report)?,
        Format::Langchain => scan_langchain(&content, &mut report)?,
        Format::OtelJson => scan_otel_json(&content, &mut report)?,
        Format::VercelAi => scan_vercel_ai(&content, &mut report)?,
        // Binary OTLP drift scanning would require pulling prost into the
        // scanner too. Skipping for v0.3 — users can still get a parse
        // error from the dispatch (or a clean summary if the feature is
        // on). Phase 2.2 extension if demand shows up.
        Format::OtelProto => {
            record(
                &mut report.unknown_top_level,
                "<binary-otlp-not-scanned>",
                0,
            );
        }
    }
    Ok(report)
}

// "Known" means the parser either renders the type or skips it on
// purpose. Claude Code writes many metadata entries next to the
// conversation (session titles, hook output, request digests, file
// history, mode changes); none of them carry timeline content, and
// reporting them buried real drift under noise. Verified against
// Claude Code sessions written 2026-10.
const CLAUDE_KNOWN_TOP: &[&str] = &[
    "user",
    "assistant",
    // Intentionally skipped metadata:
    "ai-title",
    "api-request",
    "api-request-blob",
    "api-request-shape",
    "atis-latch",
    "attachment",
    "file-history-delta",
    "file-history-snapshot",
    "last-prompt",
    "mode",
    "permission-mode",
    "pr-link",
    "queue-operation",
    "summary",
    "system",
    "tools-used",
];
const CLAUDE_KNOWN_USER_ITEMS: &[&str] = &["text", "tool_result", "image"];
// Thinking blocks are skipped: current models return them empty by default.
const CLAUDE_KNOWN_ASSISTANT_ITEMS: &[&str] =
    &["text", "tool_use", "thinking", "redacted_thinking"];

fn scan_claude_code(content: &str, report: &mut UnknownReport) {
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        report.total_lines += 1;
        let line_num = i + 1;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            record(&mut report.unknown_top_level, "<malformed-json>", line_num);
            continue;
        };
        let Some(ty) = v.get("type").and_then(|t| t.as_str()) else {
            record(&mut report.unknown_top_level, "<no-type-field>", line_num);
            continue;
        };
        if !CLAUDE_KNOWN_TOP.contains(&ty) {
            record(&mut report.unknown_top_level, ty, line_num);
            continue;
        }
        // Metadata entries (e.g. `api-request-blob`) embed whole request
        // copies; only conversation entries' items reach the timeline.
        if ty != "user" && ty != "assistant" {
            continue;
        }
        let known_items = if ty == "user" {
            CLAUDE_KNOWN_USER_ITEMS
        } else {
            CLAUDE_KNOWN_ASSISTANT_ITEMS
        };
        if let Some(items) = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        {
            for item in items {
                if let Some(item_ty) = item.get("type").and_then(|t| t.as_str())
                    && !known_items.contains(&item_ty)
                {
                    record(&mut report.unknown_content_item_types, item_ty, line_num);
                }
            }
        }
    }
}

const CODEX_KNOWN_TOP: &[&str] = &["session_meta", "event_msg", "response_item", "turn_context"];
// `reasoning` items are skipped on purpose (encrypted summaries).
const CODEX_KNOWN_PAYLOAD: &[&str] = &[
    "message",
    "function_call",
    "function_call_output",
    "custom_tool_call",
    "custom_tool_call_output",
    "local_shell_call",
    "reasoning",
];

fn scan_codex(content: &str, report: &mut UnknownReport) {
    for (i, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        report.total_lines += 1;
        let line_num = i + 1;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            record(&mut report.unknown_top_level, "<malformed-json>", line_num);
            continue;
        };
        let Some(ty) = v.get("type").and_then(|t| t.as_str()) else {
            record(&mut report.unknown_top_level, "<no-type-field>", line_num);
            continue;
        };
        if !CODEX_KNOWN_TOP.contains(&ty) {
            record(&mut report.unknown_top_level, ty, line_num);
            continue;
        }
        // For response_item entries, also track unrecognized payload.type values.
        // Other top-level kinds (session_meta, event_msg, turn_context) are
        // intentionally skipped — agx doesn't render them, so payload variation
        // is not interesting.
        if ty == "response_item"
            && let Some(payload_ty) = v
                .get("payload")
                .and_then(|p| p.get("type"))
                .and_then(|t| t.as_str())
            && !CODEX_KNOWN_PAYLOAD.contains(&payload_ty)
        {
            record(&mut report.unknown_payload_types, payload_ty, line_num);
        }
    }
}

// `info` messages are CLI notices (e.g. "request cancelled"), not turns.
const GEMINI_KNOWN_MSG_TYPES: &[&str] = &["user", "gemini", "info"];

fn scan_gemini(content: &str, report: &mut UnknownReport) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(content)
        .with_context(|| "parsing Gemini session as JSON for drift scan")?;
    let Some(messages) = v.get("messages").and_then(|m| m.as_array()) else {
        return Ok(());
    };
    for (i, msg) in messages.iter().enumerate() {
        report.total_lines += 1;
        // Use 1-indexed message position as a stand-in for line number
        let msg_idx = i + 1;
        if let Some(ty) = msg.get("type").and_then(|t| t.as_str())
            && !GEMINI_KNOWN_MSG_TYPES.contains(&ty)
        {
            record(&mut report.unknown_top_level, ty, msg_idx);
        }
    }
    Ok(())
}

const GENERIC_KNOWN_ROLES: &[&str] = &["user", "assistant", "tool", "system"];

// Run types agx renders. Everything else gets reported as a drift signal —
// retriever / parser / prompt etc. are intentionally ignored today but are
// still worth surfacing so contributors can see what's in their fixtures.
const LANGCHAIN_KNOWN_RUN_TYPES: &[&str] = &["chain", "llm", "chat_model", "tool"];

// Step types the Vercel AI SDK currently emits. New values landing in a
// future SDK release will surface here before users notice silent
// mis-parsing in their timeline.
const VERCEL_KNOWN_STEP_TYPES: &[&str] = &["initial", "continue", "tool-result"];

// Operations agx currently renders end-to-end. Everything else falls into
// unknown_top_level with the operation name as the tag — useful signal
// when new GenAI semconv operations ship.
const OTEL_KNOWN_OPERATIONS: &[&str] = &[
    "chat",
    "text_completion",
    "generate_content",
    "execute_tool",
    // Aggregate agent / workflow spans: otel_json uses them on purpose as
    // a usage fallback (see `otel_json::is_aggregate_op`).
    "invoke_agent",
    "create_agent",
    "invoke_workflow",
];

fn scan_langchain(content: &str, report: &mut UnknownReport) -> Result<()> {
    let v: serde_json::Value =
        serde_json::from_str(content).with_context(|| "parsing LangChain export for drift scan")?;
    let mut idx = 0usize;
    fn walk(run: &serde_json::Value, idx: &mut usize, report: &mut UnknownReport) {
        *idx += 1;
        report.total_lines += 1;
        if let Some(ty) = run.get("run_type").and_then(|v| v.as_str())
            && !LANGCHAIN_KNOWN_RUN_TYPES.contains(&ty)
        {
            record(&mut report.unknown_top_level, ty, *idx);
        }
        if let Some(children) = run.get("child_runs").and_then(|v| v.as_array()) {
            for child in children {
                walk(child, idx, report);
            }
        }
    }
    walk(&v, &mut idx, report);
    Ok(())
}

fn scan_vercel_ai(content: &str, report: &mut UnknownReport) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(content)
        .with_context(|| "parsing Vercel AI SDK session for drift scan")?;
    // Track steps (if `steps[]` is present) or treat the root as a single
    // pseudo-step.
    if let Some(steps) = v.get("steps").and_then(|s| s.as_array()) {
        for (i, step) in steps.iter().enumerate() {
            report.total_lines += 1;
            if let Some(ty) = step.get("stepType").and_then(|v| v.as_str())
                && !VERCEL_KNOWN_STEP_TYPES.contains(&ty)
            {
                record(&mut report.unknown_top_level, ty, i + 1);
            }
        }
    } else {
        report.total_lines += 1;
    }
    Ok(())
}

fn scan_otel_json(content: &str, report: &mut UnknownReport) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(content)
        .with_context(|| "parsing OTel JSON session for drift scan")?;
    let Some(resource_spans) = v.get("resourceSpans").and_then(|x| x.as_array()) else {
        return Ok(());
    };
    let mut span_idx = 0usize;
    for rs in resource_spans {
        let Some(scope_spans) = rs.get("scopeSpans").and_then(|x| x.as_array()) else {
            continue;
        };
        for ss in scope_spans {
            let Some(spans) = ss.get("spans").and_then(|x| x.as_array()) else {
                continue;
            };
            for span in spans {
                span_idx += 1;
                report.total_lines += 1;
                let Some(attrs) = span.get("attributes").and_then(|x| x.as_array()) else {
                    continue;
                };
                let mut op: Option<String> = None;
                for kv in attrs {
                    if kv.get("key").and_then(|k| k.as_str()) == Some("gen_ai.operation.name")
                        && let Some(s) = kv
                            .get("value")
                            .and_then(|v| v.get("stringValue"))
                            .and_then(|v| v.as_str())
                    {
                        op = Some(s.to_string());
                    }
                }
                if let Some(op) = op
                    && !OTEL_KNOWN_OPERATIONS.contains(&op.as_str())
                {
                    record(&mut report.unknown_top_level, &op, span_idx);
                }
            }
        }
    }
    Ok(())
}

fn scan_generic(content: &str, report: &mut UnknownReport) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(content)
        .with_context(|| "parsing generic session as JSON for drift scan")?;
    let Some(messages) = v.get("messages").and_then(|m| m.as_array()) else {
        return Ok(());
    };
    for (i, msg) in messages.iter().enumerate() {
        report.total_lines += 1;
        let msg_idx = i + 1;
        if let Some(role) = msg.get("role").and_then(|r| r.as_str())
            && !GENERIC_KNOWN_ROLES.contains(&role)
        {
            record(&mut report.unknown_top_level, role, msg_idx);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_file(content: &str) -> NamedTempFile {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f
    }

    #[test]
    fn claude_clean_session_reports_no_unknowns() {
        let jsonl = r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"hi"}}
{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"hello"}]}}
"#;
        let f = write_file(jsonl);
        let report = scan(Format::ClaudeCode, f.path()).unwrap();
        assert_eq!(report.total_lines, 2);
        assert!(report.is_clean());
    }

    #[test]
    fn claude_metadata_entries_are_not_scanned_for_items() {
        let jsonl = r#"{"type":"api-request-blob","message":{"role":"user","content":[{"type":"tool_addition","tool":{}}]}}
"#;
        let mut report = UnknownReport::default();
        scan_claude_code(jsonl, &mut report);
        assert!(report.unknown_top_level.is_empty());
        assert!(report.unknown_content_item_types.is_empty());
    }

    #[test]
    fn claude_unknown_top_level_type_recorded() {
        let jsonl = r#"{"type":"user","uuid":"u1","message":{"role":"user","content":"hi"}}
{"type":"future-entry","future-entry":"…"}
{"type":"future-entry","future-entry":"another"}
"#;
        let f = write_file(jsonl);
        let report = scan(Format::ClaudeCode, f.path()).unwrap();
        assert_eq!(
            report.unknown_top_level.get("future-entry").unwrap(),
            &vec![2, 3]
        );
    }

    #[test]
    fn claude_unknown_content_item_recorded() {
        let jsonl = r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"future_block","content":"…"}]}}
"#;
        let f = write_file(jsonl);
        let report = scan(Format::ClaudeCode, f.path()).unwrap();
        assert_eq!(
            report
                .unknown_content_item_types
                .get("future_block")
                .unwrap(),
            &vec![1]
        );
    }

    #[test]
    fn codex_unknown_payload_type_recorded() {
        let jsonl = r#"{"type":"response_item","payload":{"type":"future_payload"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[]}}
"#;
        let f = write_file(jsonl);
        let report = scan(Format::Codex, f.path()).unwrap();
        assert_eq!(
            report.unknown_payload_types.get("future_payload").unwrap(),
            &vec![1]
        );
    }

    #[test]
    fn codex_known_top_levels_not_reported() {
        let jsonl = r#"{"type":"session_meta","payload":{}}
{"type":"event_msg","payload":{}}
{"type":"turn_context","payload":{}}
"#;
        let f = write_file(jsonl);
        let report = scan(Format::Codex, f.path()).unwrap();
        assert!(report.is_clean());
    }

    #[test]
    fn gemini_unknown_message_type_recorded() {
        let json = r#"{"sessionId":"s1","messages":[
            {"type":"user","content":"hi"},
            {"type":"future","content":"…"},
            {"type":"system","content":"…"}
        ]}"#;
        let f = write_file(json);
        let report = scan(Format::Gemini, f.path()).unwrap();
        assert_eq!(report.unknown_top_level.get("future").unwrap(), &vec![2]);
        assert_eq!(report.unknown_top_level.get("system").unwrap(), &vec![3]);
    }

    #[test]
    fn generic_unknown_role_recorded() {
        let json = r#"{"messages":[
            {"role":"user","content":"hi"},
            {"role":"developer","content":"…"}
        ]}"#;
        let f = write_file(json);
        let report = scan(Format::Generic, f.path()).unwrap();
        assert_eq!(report.unknown_top_level.get("developer").unwrap(), &vec![2]);
    }

    #[test]
    fn report_print_clean_session() {
        let report = UnknownReport {
            format: Some(Format::ClaudeCode),
            path: PathBuf::from("/tmp/x"),
            total_lines: 5,
            ..UnknownReport::default()
        };
        let mut out = Vec::new();
        report.print(&mut out).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("no unknown"));
        assert!(s.contains("lines=5"));
    }

    #[test]
    fn report_print_with_unknowns_shows_first_lines() {
        let mut report = UnknownReport {
            format: Some(Format::Codex),
            path: PathBuf::from("/tmp/x"),
            total_lines: 10,
            ..UnknownReport::default()
        };
        record(&mut report.unknown_payload_types, "reasoning", 3);
        record(&mut report.unknown_payload_types, "reasoning", 7);
        let mut out = Vec::new();
        report.print(&mut out).unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains("reasoning"));
        assert!(s.contains("count=2"));
    }

    #[test]
    fn otel_agent_and_workflow_operations_are_known() {
        let span = |op: &str| {
            format!(
                r#"{{"attributes":[{{"key":"gen_ai.operation.name","value":{{"stringValue":"{op}"}}}}]}}"#
            )
        };
        let spans: Vec<String> = [
            "invoke_agent",
            "create_agent",
            "invoke_workflow",
            "chat",
            "mystery_op",
        ]
        .iter()
        .map(|op| span(op))
        .collect();
        let content = format!(
            r#"{{"resourceSpans":[{{"scopeSpans":[{{"spans":[{}]}}]}}]}}"#,
            spans.join(",")
        );
        let mut report = UnknownReport::default();
        scan_otel_json(&content, &mut report).unwrap();
        let unknown: Vec<&str> = report
            .unknown_top_level
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(unknown, ["mystery_op"]);
    }
}
