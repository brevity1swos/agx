//! OpenTelemetry `GenAI` parser — reads OTLP-JSON trace exports produced by
//! `otel-desktop-viewer`, `otel-cli export`, and direct `application/json`
//! OTLP endpoints. Maps `OTel` `GenAI` semantic-convention attributes into the
//! shared `timeline::Step` model.
//!
//! Coverage is deliberately focused on the attribute shape most
//! instrumentation libraries emit today:
//!
//! - `gen_ai.operation.name` drives span classification
//!   (`chat` / `text_completion` / `execute_tool`)
//! - `gen_ai.prompt.{N}.role` / `.content` produce user / system steps,
//!   skipping any leading prompts that replay turns already on the timeline
//! - `gen_ai.completion.{N}.role` / `.content` produce assistant steps
//! - `gen_ai.tool.name` / `.call.id` / `.call.arguments` / `.call.result`
//!   on an `execute_tool` span produce a paired `tool_use` + `tool_result`
//! - `gen_ai.request.model` + `gen_ai.usage.input_tokens` / `.output_tokens`
//!   / `.cache_read_tokens` / `.cache_creation_tokens` attach to the first
//!   step emitted from the span (same convention as other agx parsers)
//!
//! The parser intentionally ignores spans with no `gen_ai.*` attributes —
//! generic HTTP/DB spans in the same trace don't belong in an agent
//! timeline. It also ignores `OpenInference` attributes (`llm.*`) today;
//! they'll be added in a follow-up if fixtures land in `tests/corpus/`.

use crate::timeline::{
    Step, StepKind, Usage, assistant_text_step, attach_usage_to_first, compute_durations,
    null_as_default, tool_result_step, tool_use_step, user_text_step,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(
        default,
        rename = "resourceSpans",
        deserialize_with = "null_as_default"
    )]
    resource_spans: Vec<ResourceSpans>,
}

#[derive(Debug, Deserialize)]
struct ResourceSpans {
    #[serde(default, rename = "scopeSpans", deserialize_with = "null_as_default")]
    scope_spans: Vec<ScopeSpans>,
}

#[derive(Debug, Deserialize)]
struct ScopeSpans {
    #[serde(default, deserialize_with = "null_as_default")]
    spans: Vec<Span>,
}

#[derive(Debug, Deserialize)]
struct Span {
    /// Parsed for future use as a step label fallback when
    /// `gen_ai.operation.name` is missing; no reader today.
    #[serde(default)]
    #[allow(dead_code)]
    name: String,
    #[serde(
        default,
        rename = "startTimeUnixNano",
        deserialize_with = "nanos_from_string_or_number"
    )]
    start_time_unix_nano: Option<u64>,
    #[serde(
        default,
        rename = "endTimeUnixNano",
        deserialize_with = "nanos_from_string_or_number"
    )]
    end_time_unix_nano: Option<u64>,
    #[serde(default, deserialize_with = "null_as_default")]
    attributes: Vec<KeyValue>,
}

/// OTLP-JSON encodes fixed64 nano timestamps as decimal strings, but
/// several exporters write plain JSON numbers (or `null`). Accept all
/// three; anything unparseable degrades to `None` (sorted first) rather
/// than failing the whole file.
fn nanos_from_string_or_number<'de, D>(d: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => s.parse().ok(),
        serde_json::Value::Number(n) => n.as_u64(),
        _ => None,
    })
}

#[derive(Debug, Deserialize)]
struct KeyValue {
    key: String,
    value: serde_json::Value,
}

pub fn load(path: &Path) -> Result<Vec<Step>> {
    let content = crate::timeline::read_lossy(path)
        .with_context(|| format!("reading OTel JSON file: {}", path.display()))?;
    let envelope: Envelope = serde_json::from_str(&content)
        .with_context(|| format!("parsing OTel JSON: {}", path.display()))?;

    // Flatten every span into a single chronologically-ordered list. We
    // sort by startTimeUnixNano so multiple ResourceSpans / ScopeSpans in
    // one file merge cleanly.
    let spans = envelope
        .resource_spans
        .iter()
        .flat_map(|rs| &rs.scope_spans)
        .flat_map(|ss| &ss.spans)
        .map(|span| SpanData {
            attrs: index_attributes(&span.attributes),
            start_ns: span.start_time_unix_nano,
            end_ns: span.end_time_unix_nano,
        })
        .collect();
    Ok(build_steps(spans))
}

/// One span reduced to what the timeline needs. Shared by the JSON and
/// binary OTLP decoders. Zero timestamps mean "unset" in OTLP.
pub(crate) struct SpanData {
    pub attrs: HashMap<String, serde_json::Value>,
    pub start_ns: Option<u64>,
    pub end_ns: Option<u64>,
}

/// Usage from a span that emitted no step of its own.
type PendingUsage = (Option<String>, Usage);

/// Sort spans by start time and convert them to one timeline.
pub(crate) fn build_steps(mut spans: Vec<SpanData>) -> Vec<Step> {
    let op = |span: &SpanData| get_str(&span.attrs, "gen_ai.operation.name").map(str::to_string);
    // Agent-level spans repeat the usage and messages of the LLM spans
    // inside them. Skip them when those are present; a trace that only has
    // agent-level spans still renders.
    let has_llm_spans = spans
        .iter()
        .any(|s| op(s).is_some_and(|o| !is_aggregate_op(&o) && o != "execute_tool"));
    if has_llm_spans {
        spans.retain(|s| !op(s).is_some_and(|o| is_aggregate_op(&o)));
    }
    spans.sort_by_key(|s| s.start_ns.unwrap_or(0));

    let mut steps: Vec<Step> = Vec::new();
    let mut pending: Vec<PendingUsage> = Vec::new();
    for span in &spans {
        append_span(span, &mut steps, &mut pending);
    }
    // Usage nothing followed: anchor it on the last steps without any.
    for (model, usage) in pending.into_iter().rev() {
        if let Some(idx) = steps.iter().rposition(has_no_usage) {
            attach_usage_to_first(&mut steps, idx, model.as_deref(), &usage);
        }
    }
    compute_durations(&mut steps);
    steps
}

fn is_aggregate_op(op: &str) -> bool {
    matches!(op, "invoke_agent" | "create_agent" | "invoke_workflow")
}

fn has_no_usage(step: &Step) -> bool {
    step.tokens_in.is_none() && step.tokens_out.is_none() && step.model.is_none()
}

/// Convert `OTel`'s `AnyValue` shape to a plain `serde_json::Value` keyed by
/// attribute name. Numeric values in OTLP JSON come as strings under
/// `intValue` (JSON's int64 gap); normalize them to JSON numbers where
/// possible so downstream code can just ask `as_u64()` / `as_str()`.
fn index_attributes(attrs: &[KeyValue]) -> HashMap<String, serde_json::Value> {
    let mut out: HashMap<String, serde_json::Value> = HashMap::new();
    for kv in attrs {
        if let Some(v) = unwrap_any_value(&kv.value) {
            out.insert(kv.key.clone(), v);
        }
    }
    out
}

fn unwrap_any_value(v: &serde_json::Value) -> Option<serde_json::Value> {
    let obj = v.as_object()?;
    if let Some(s) = obj.get("stringValue").and_then(|x| x.as_str()) {
        return Some(serde_json::Value::String(s.to_string()));
    }
    if let Some(i) = obj.get("intValue") {
        // OTLP encodes int64 as a string to preserve precision over JSON;
        // parse back to a JSON number when it fits.
        if let Some(s) = i.as_str()
            && let Ok(n) = s.parse::<u64>()
        {
            return Some(serde_json::Value::Number(n.into()));
        }
        if let Some(n) = i.as_u64() {
            return Some(serde_json::Value::Number(n.into()));
        }
    }
    if let Some(b) = obj.get("boolValue").and_then(serde_json::Value::as_bool) {
        return Some(serde_json::Value::Bool(b));
    }
    if let Some(d) = obj.get("doubleValue").and_then(serde_json::Value::as_f64) {
        return serde_json::Number::from_f64(d).map(serde_json::Value::Number);
    }
    None
}

fn append_span(span: &SpanData, steps: &mut Vec<Step>, pending: &mut Vec<PendingUsage>) {
    let attrs = &span.attrs;
    let Some(op) = get_str(attrs, "gen_ai.operation.name") else {
        // No GenAI marker — skip (generic HTTP/DB spans don't belong on an
        // agent timeline).
        return;
    };
    let first_idx = steps.len();
    let to_ms = |ns: Option<u64>| ns.filter(|&n| n > 0).map(|n| n / 1_000_000);
    let start = to_ms(span.start_ns);
    let end = to_ms(span.end_ns).or(start);

    match op {
        "execute_tool" => append_tool_span(attrs, start, end, steps),
        // chat / text_completion / generate_content all share the flat
        // prompt/completion attribute layout.
        _ => append_llm_span(attrs, start, end, steps),
    }

    // Attach model + usage to the first step emitted from this span. Same
    // convention as the other parsers — avoids double-counting in corpus
    // sums when one span produces multiple steps. A chat span whose
    // completion is only tool calls emits nothing itself; its usage waits
    // for the next span's steps (normally the tool_use it asked for).
    let usage = Usage {
        tokens_in: get_u64(attrs, "gen_ai.usage.input_tokens")
            .or_else(|| get_u64(attrs, "gen_ai.usage.prompt_tokens")),
        tokens_out: get_u64(attrs, "gen_ai.usage.output_tokens")
            .or_else(|| get_u64(attrs, "gen_ai.usage.completion_tokens")),
        cache_read: get_u64(attrs, "gen_ai.usage.cache_read_tokens"),
        cache_create: get_u64(attrs, "gen_ai.usage.cache_creation_tokens"),
        cache_create_1h: None,
    };
    let model =
        get_str(attrs, "gen_ai.request.model").or_else(|| get_str(attrs, "gen_ai.response.model"));
    if steps.len() > first_idx {
        attach_usage_to_first(steps, first_idx, model, &usage);
    } else if !usage.is_empty() {
        pending.push((model.map(str::to_string), usage));
    }
    let mut attached = 0;
    for (model, usage) in pending.iter() {
        let Some(idx) = (first_idx..steps.len()).find(|&i| has_no_usage(&steps[i])) else {
            break;
        };
        attach_usage_to_first(steps, idx, model.as_deref(), usage);
        attached += 1;
    }
    pending.drain(..attached);
}

fn append_llm_span(
    attrs: &HashMap<String, serde_json::Value>,
    start: Option<u64>,
    end: Option<u64>,
    steps: &mut Vec<Step>,
) {
    // Walk gen_ai.prompt.{N}.* in numeric order, then completion.{N}.*
    // Skip system prompts on the timeline — agx mirrors the other parsers'
    // behavior (system messages are configuration, not turns).
    let prompt_msgs = indexed_messages(attrs, "gen_ai.prompt");
    let prompts: Vec<(StepKind, &str)> = prompt_msgs
        .iter()
        .filter_map(|(role, content)| {
            let kind = match role.as_str() {
                "user" => StepKind::UserText,
                "assistant" => StepKind::AssistantText,
                _ => return None,
            };
            let text = content.trim();
            (!text.is_empty()).then_some((kind, text))
        })
        .collect();

    // Most instrumentation replays the full conversation in every chat
    // span's prompts. Skip the leading run of prompts that matches the
    // text turns already on the timeline (in order) so earlier turns
    // aren't re-emitted; a span whose prompts diverge from that history
    // (e.g. a separate sub-agent conversation) emits everything after the
    // divergence point. Derived from `steps` rather than parser state so
    // the binary OTLP path, which shares this function, gets it too.
    let already_emitted = steps
        .iter()
        .filter(|s| matches!(s.kind, StepKind::UserText | StepKind::AssistantText))
        .zip(&prompts)
        .take_while(|(s, (kind, text))| s.kind == *kind && s.detail == *text)
        .count();

    for &(kind, text) in &prompts[already_emitted..] {
        let mut s = if kind == StepKind::UserText {
            user_text_step(text)
        } else {
            assistant_text_step(text)
        };
        s.timestamp_ms = start;
        steps.push(s);
    }
    for (role, content) in indexed_messages(attrs, "gen_ai.completion") {
        let text = content.trim();
        if text.is_empty() {
            continue;
        }
        if role == "assistant" || role == "model" {
            let mut s = assistant_text_step(text);
            s.timestamp_ms = end;
            steps.push(s);
        }
    }
}

fn append_tool_span(
    attrs: &HashMap<String, serde_json::Value>,
    start: Option<u64>,
    end: Option<u64>,
    steps: &mut Vec<Step>,
) {
    let name = get_str(attrs, "gen_ai.tool.name").unwrap_or("(unknown)");
    let id = get_str(attrs, "gen_ai.tool.call.id").unwrap_or("");
    let input = get_str(attrs, "gen_ai.tool.call.arguments").unwrap_or("");
    let mut use_step = tool_use_step(id, name, input);
    use_step.timestamp_ms = start;
    steps.push(use_step);

    // When the instrumentation flattens the tool result into the same span
    // (common for OpenLLMetry), emit a paired tool_result immediately.
    // Newer GenAI semconv emits the result on a separate span event; that
    // path becomes relevant when we add event parsing (TODO).
    if let Some(result) = get_str(attrs, "gen_ai.tool.call.result") {
        let mut res_step = tool_result_step(id, result, Some(name), Some(input));
        res_step.timestamp_ms = end;
        steps.push(res_step);
    }
}

/// Scan attrs for keys matching `{prefix}.{N}.role` / `.content` and return
/// `(role, content)` pairs in numeric order. Missing / empty entries are
/// skipped. Supports arbitrary indices — most instrumentation emits 0 / 1
/// but some flatten whole conversations into a single span.
fn indexed_messages(
    attrs: &HashMap<String, serde_json::Value>,
    prefix: &str,
) -> Vec<(String, String)> {
    // Build (index → (role, content)) then sort by index.
    let mut by_index: HashMap<u32, (Option<String>, Option<String>)> = HashMap::new();
    let role_suffix = ".role";
    let content_suffix = ".content";
    for (key, val) in attrs {
        let Some(rest) = key.strip_prefix(prefix) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix('.') else {
            continue;
        };
        let (idx_part, suffix) = match rest.find('.') {
            Some(p) => rest.split_at(p),
            None => continue,
        };
        let Ok(idx) = idx_part.parse::<u32>() else {
            continue;
        };
        let entry = by_index.entry(idx).or_default();
        if suffix == role_suffix
            && let Some(s) = val.as_str()
        {
            entry.0 = Some(s.to_string());
        } else if suffix == content_suffix
            && let Some(s) = val.as_str()
        {
            entry.1 = Some(s.to_string());
        }
    }
    let mut indexed: Vec<(u32, String, String)> = by_index
        .into_iter()
        .filter_map(|(idx, (role, content))| {
            let role = role?;
            let content = content?;
            Some((idx, role, content))
        })
        .collect();
    indexed.sort_by_key(|(idx, _, _)| *idx);
    indexed.into_iter().map(|(_, r, c)| (r, c)).collect()
}

fn get_str<'a>(attrs: &'a HashMap<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    attrs.get(key).and_then(|v| v.as_str())
}

fn get_u64(attrs: &HashMap<String, serde_json::Value>, key: &str) -> Option<u64> {
    attrs.get(key).and_then(serde_json::Value::as_u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::StepKind;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn write_file(content: &str) -> NamedTempFile {
        let mut f = NamedTempFile::new().unwrap();
        f.write_all(content.as_bytes()).unwrap();
        f
    }

    const MINIMAL_CHAT: &str = r#"{
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [{
                    "name": "chat",
                    "startTimeUnixNano": "1000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.request.model", "value": {"stringValue": "gpt-5"}},
                        {"key": "gen_ai.usage.input_tokens", "value": {"intValue": "100"}},
                        {"key": "gen_ai.usage.output_tokens", "value": {"intValue": "50"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "hello"}},
                        {"key": "gen_ai.completion.0.role", "value": {"stringValue": "assistant"}},
                        {"key": "gen_ai.completion.0.content", "value": {"stringValue": "hi"}}
                    ]
                }]
            }]
        }]
    }"#;

    #[test]
    fn parses_prompt_and_completion_into_two_steps() {
        let f = write_file(MINIMAL_CHAT);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].kind, StepKind::UserText);
        assert!(steps[0].detail.contains("hello"));
        assert_eq!(steps[1].kind, StepKind::AssistantText);
        assert!(steps[1].detail.contains("hi"));
    }

    #[test]
    fn attaches_model_and_usage_to_first_step_of_span() {
        let f = write_file(MINIMAL_CHAT);
        let steps = load(f.path()).unwrap();
        // Convention: usage attaches to the FIRST step emitted from the
        // span (user prompt in this case). Corpus sums don't double-count.
        assert_eq!(steps[0].model.as_deref(), Some("gpt-5"));
        assert_eq!(steps[0].tokens_in, Some(100));
        assert_eq!(steps[0].tokens_out, Some(50));
        assert_eq!(steps[1].model, None);
        assert_eq!(steps[1].tokens_in, None);
    }

    #[test]
    fn system_role_prompts_are_dropped() {
        let json = r#"{
            "resourceSpans": [{
                "scopeSpans": [{
                    "spans": [{
                        "startTimeUnixNano": "1000000000",
                        "attributes": [
                            {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                            {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "system"}},
                            {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "you are helpful"}},
                            {"key": "gen_ai.prompt.1.role", "value": {"stringValue": "user"}},
                            {"key": "gen_ai.prompt.1.content", "value": {"stringValue": "real question"}}
                        ]
                    }]
                }]
            }]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, StepKind::UserText);
        assert!(steps[0].detail.contains("real question"));
    }

    #[test]
    fn execute_tool_span_produces_paired_use_and_result() {
        let json = r#"{
            "resourceSpans": [{
                "scopeSpans": [{
                    "spans": [{
                        "startTimeUnixNano": "1000000000",
                        "attributes": [
                            {"key": "gen_ai.operation.name", "value": {"stringValue": "execute_tool"}},
                            {"key": "gen_ai.tool.name", "value": {"stringValue": "list_dir"}},
                            {"key": "gen_ai.tool.call.id", "value": {"stringValue": "call_x"}},
                            {"key": "gen_ai.tool.call.arguments", "value": {"stringValue": "{\"p\":\".\"}"}},
                            {"key": "gen_ai.tool.call.result", "value": {"stringValue": "a\nb\n"}}
                        ]
                    }]
                }]
            }]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].kind, StepKind::ToolUse);
        assert!(steps[0].label.contains("list_dir"));
        assert_eq!(steps[1].kind, StepKind::ToolResult);
        assert!(steps[1].detail.contains("a\nb"));
    }

    #[test]
    fn spans_without_genai_marker_are_ignored() {
        // A generic HTTP span in the same trace must not produce timeline
        // steps. This is what lets agx coexist with non-AI OTel spans
        // without being noisy.
        let json = r#"{
            "resourceSpans": [{
                "scopeSpans": [{
                    "spans": [
                        {
                            "name": "HTTP GET",
                            "startTimeUnixNano": "1000000000",
                            "attributes": [
                                {"key": "http.method", "value": {"stringValue": "GET"}}
                            ]
                        },
                        {
                            "name": "chat",
                            "startTimeUnixNano": "2000000000",
                            "attributes": [
                                {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                                {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                                {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "hi"}}
                            ]
                        }
                    ]
                }]
            }]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, StepKind::UserText);
    }

    #[test]
    fn spans_sorted_by_start_time_across_resource_and_scope_boundaries() {
        // Two ResourceSpans in arbitrary order; agx must interleave by
        // startTimeUnixNano so the timeline is chronological.
        let json = r#"{
            "resourceSpans": [
                {"scopeSpans": [{"spans": [{
                    "startTimeUnixNano": "3000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "third"}}
                    ]
                }]}]},
                {"scopeSpans": [{"spans": [{
                    "startTimeUnixNano": "1000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "first"}}
                    ]
                }]}]}
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert!(steps[0].detail.contains("first"));
        assert!(steps[1].detail.contains("third"));
    }

    #[test]
    fn full_history_prompts_are_not_re_emitted() {
        // Second chat span replays the whole conversation in
        // gen_ai.prompt.N (system + u1 + a1) before the new user turn.
        // Only the new turn should land on the timeline.
        let json = r#"{
            "resourceSpans": [{"scopeSpans": [{"spans": [
                {
                    "startTimeUnixNano": "1000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "system"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "be brief"}},
                        {"key": "gen_ai.prompt.1.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.1.content", "value": {"stringValue": "u1"}},
                        {"key": "gen_ai.completion.0.role", "value": {"stringValue": "assistant"}},
                        {"key": "gen_ai.completion.0.content", "value": {"stringValue": "a1"}}
                    ]
                },
                {
                    "startTimeUnixNano": "2000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.usage.input_tokens", "value": {"intValue": "77"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "system"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "be brief"}},
                        {"key": "gen_ai.prompt.1.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.1.content", "value": {"stringValue": "u1"}},
                        {"key": "gen_ai.prompt.2.role", "value": {"stringValue": "assistant"}},
                        {"key": "gen_ai.prompt.2.content", "value": {"stringValue": "a1"}},
                        {"key": "gen_ai.prompt.3.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.3.content", "value": {"stringValue": "u2"}},
                        {"key": "gen_ai.completion.0.role", "value": {"stringValue": "assistant"}},
                        {"key": "gen_ai.completion.0.content", "value": {"stringValue": "a2"}}
                    ]
                }
            ]}]}]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        let details: Vec<&str> = steps.iter().map(|s| s.detail.as_str()).collect();
        assert_eq!(details, vec!["u1", "a1", "u2", "a2"]);
        // Usage of the second span anchors on its first *emitted* step.
        assert_eq!(steps[2].tokens_in, Some(77));
    }

    #[test]
    fn non_matching_prompt_history_is_still_emitted() {
        // A span whose prompts don't start with the seen history (e.g. a
        // separate sub-agent conversation) emits everything.
        let json = r#"{
            "resourceSpans": [{"scopeSpans": [{"spans": [
                {
                    "startTimeUnixNano": "1000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "u1"}}
                    ]
                },
                {
                    "startTimeUnixNano": "2000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "other"}},
                        {"key": "gen_ai.prompt.1.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.1.content", "value": {"stringValue": "u1"}}
                    ]
                }
            ]}]}]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        let details: Vec<&str> = steps.iter().map(|s| s.detail.as_str()).collect();
        assert_eq!(details, vec!["u1", "other", "u1"]);
    }

    #[test]
    fn numeric_start_time_unix_nano_is_accepted() {
        // Some exporters write the nano timestamp as a JSON number (or
        // null) rather than the OTLP-JSON string form.
        let json = r#"{
            "resourceSpans": [{"scopeSpans": [{"spans": [
                {
                    "startTimeUnixNano": 3000000000,
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "second"}}
                    ]
                },
                {
                    "startTimeUnixNano": "1000000000",
                    "attributes": [
                        {"key": "gen_ai.operation.name", "value": {"stringValue": "chat"}},
                        {"key": "gen_ai.prompt.0.role", "value": {"stringValue": "user"}},
                        {"key": "gen_ai.prompt.0.content", "value": {"stringValue": "first"}}
                    ]
                },
                {
                    "startTimeUnixNano": null,
                    "attributes": [
                        {"key": "http.method", "value": {"stringValue": "GET"}}
                    ]
                }
            ]}]}]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert!(steps[0].detail.contains("first"));
        assert_eq!(steps[0].timestamp_ms, Some(1_000));
        assert!(steps[1].detail.contains("second"));
        assert_eq!(steps[1].timestamp_ms, Some(3_000));
    }

    #[test]
    fn full_fixture_parses_without_error() {
        let steps = load(Path::new("../../assets/sample_otel_json_traces.json")).unwrap();
        // Fixture: user, assistant text, tool_use, tool_result, assistant text
        assert_eq!(steps.len(), 5);
        assert_eq!(steps[0].kind, StepKind::UserText);
        assert_eq!(steps[1].kind, StepKind::AssistantText);
        assert_eq!(steps[2].kind, StepKind::ToolUse);
        assert_eq!(steps[3].kind, StepKind::ToolResult);
        assert_eq!(steps[4].kind, StepKind::AssistantText);
        // Model/tokens on the first span's first step (user)
        assert_eq!(steps[0].model.as_deref(), Some("gpt-5"));
        assert_eq!(steps[0].tokens_in, Some(120));
    }

    fn span(start: u64, attrs: &[(&str, serde_json::Value)]) -> SpanData {
        SpanData {
            attrs: attrs
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
            start_ns: Some(start * 1_000_000_000),
            end_ns: Some((start + 2) * 1_000_000_000),
        }
    }

    fn chat(start: u64, completion: &str) -> SpanData {
        let mut attrs = vec![
            ("gen_ai.operation.name", "chat".into()),
            ("gen_ai.usage.input_tokens", 100.into()),
            ("gen_ai.usage.output_tokens", 10.into()),
            ("gen_ai.prompt.0.role", "user".into()),
            ("gen_ai.prompt.0.content", "q".into()),
        ];
        if !completion.is_empty() {
            attrs.push(("gen_ai.completion.0.role", "assistant".into()));
            attrs.push(("gen_ai.completion.0.content", completion.into()));
        }
        span(start, &attrs)
    }

    fn tool(start: u64) -> SpanData {
        span(
            start,
            &[
                ("gen_ai.operation.name", "execute_tool".into()),
                ("gen_ai.tool.name", "t".into()),
                ("gen_ai.tool.call.result", "r".into()),
            ],
        )
    }

    fn total_in(steps: &[Step]) -> u64 {
        crate::timeline::compute_session_totals(steps).tokens_in
    }

    #[test]
    fn tool_call_only_chat_spans_keep_their_usage() {
        let steps = build_steps(vec![chat(1, ""), chat(4, ""), tool(7), chat(10, "done")]);
        assert_eq!(total_in(&steps), 300);
        // Nothing follows the last span.
        assert_eq!(total_in(&build_steps(vec![chat(1, "a"), chat(4, "")])), 200);
    }

    #[test]
    fn agent_spans_do_not_repeat_the_llm_spans_inside_them() {
        let mut agent = chat(0, "done");
        agent
            .attrs
            .insert("gen_ai.operation.name".into(), "invoke_agent".into());
        let steps = build_steps(vec![chat(1, "done")]);
        let agent_only_attrs = agent.attrs.clone();
        let with_agent = build_steps(vec![agent, chat(1, "done")]);
        assert_eq!(with_agent.len(), steps.len());
        assert_eq!(total_in(&with_agent), 100);
        // Without LLM spans the agent span is all there is.
        let alone = SpanData {
            attrs: agent_only_attrs,
            start_ns: None,
            end_ns: None,
        };
        let steps = build_steps(vec![alone]);
        assert_eq!(total_in(&steps), 100);
        assert_eq!(steps[0].timestamp_ms, None);
    }

    #[test]
    fn tool_results_are_stamped_with_the_span_end() {
        let steps = build_steps(vec![tool(7)]);
        assert_eq!(steps[1].duration_ms, Some(2_000));
    }
}
