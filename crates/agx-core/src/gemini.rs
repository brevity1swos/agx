use crate::timeline::{
    Step, Usage, assistant_text_step, attach_usage_to_first, compute_durations, parse_iso_ms,
    pretty_json, tool_result_step, tool_use_step, user_text_step,
};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
struct Session {
    #[serde(default)]
    messages: Vec<Message>,
}

#[derive(Debug, Deserialize)]
struct Message {
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    content: serde_json::Value,
    #[serde(default, rename = "toolCalls")]
    tool_calls: Vec<ToolCall>,
    #[serde(default)]
    model: Option<String>,
    /// Gemini's native usage shape is `usageMetadata` with camelCase fields
    /// per the Gemini API. Optional — absent on older sessions and on
    /// non-model messages.
    #[serde(default, rename = "usageMetadata")]
    usage_metadata: Option<GeminiUsage>,
    /// What Gemini CLI actually writes to its session files, instead of
    /// the API's `usageMetadata`.
    #[serde(default)]
    tokens: Option<GeminiCliTokens>,
}

/// Gemini CLI's per-message token counters. `input` includes `cached`
/// (it comes from the API's `promptTokenCount`), `tool` is the separate
/// tool-use prompt (`toolUsePromptTokenCount`) billed as input, and
/// `thoughts` are billed at the output rate, so they fold into `tokens_out`.
#[derive(Debug, Deserialize)]
struct GeminiCliTokens {
    #[serde(default)]
    input: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
    #[serde(default)]
    cached: Option<u64>,
    #[serde(default)]
    thoughts: Option<u64>,
    #[serde(default)]
    tool: Option<u64>,
}

impl GeminiCliTokens {
    fn usage(&self) -> Usage {
        Usage::from_cache_inclusive(
            sum_counts(self.input, self.tool),
            self.cached,
            sum_counts(self.output, self.thoughts),
        )
    }
}

/// Sum of two optional counters; `None` only when both are absent.
fn sum_counts(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
    }
}

#[derive(Debug, Deserialize)]
struct GeminiUsage {
    #[serde(default, rename = "promptTokenCount")]
    prompt_tokens: Option<u64>,
    #[serde(default, rename = "candidatesTokenCount")]
    output_tokens: Option<u64>,
    #[serde(default, rename = "cachedContentTokenCount")]
    cached_tokens: Option<u64>,
    /// Thinking tokens, not included in `candidatesTokenCount` but billed
    /// at the output rate.
    #[serde(default, rename = "thoughtsTokenCount")]
    thoughts_tokens: Option<u64>,
    /// Tool-use prompt tokens, not included in `promptTokenCount` but
    /// billed at the input rate.
    #[serde(default, rename = "toolUsePromptTokenCount")]
    tool_use_prompt_tokens: Option<u64>,
}

impl GeminiUsage {
    /// `promptTokenCount` includes `cachedContentTokenCount`, so the
    /// cache-inclusive constructor subtracts the cached share.
    fn usage(&self) -> Usage {
        Usage::from_cache_inclusive(
            sum_counts(self.prompt_tokens, self.tool_use_prompt_tokens),
            self.cached_tokens,
            sum_counts(self.output_tokens, self.thoughts_tokens),
        )
    }
}

#[derive(Debug, Deserialize)]
struct ToolCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    args: serde_json::Value,
    #[serde(default)]
    result: serde_json::Value,
}

pub fn load(path: &Path) -> Result<Vec<Step>> {
    let content = crate::timeline::read_lossy(path)
        .with_context(|| format!("reading gemini session file: {}", path.display()))?;
    let session: Session = serde_json::from_str(&content)
        .with_context(|| format!("parsing gemini session file: {}", path.display()))?;

    let mut steps = Vec::new();
    for msg in &session.messages {
        let msg_ts = msg.timestamp.as_deref().and_then(parse_iso_ms);
        match msg.msg_type.as_str() {
            "user" => {
                let text = extract_message_text(&msg.content);
                if !text.trim().is_empty() {
                    let mut step = user_text_step(&text);
                    step.timestamp_ms = msg_ts;
                    steps.push(step);
                }
            }
            "gemini" => {
                let first_idx = steps.len();
                let text = extract_message_text(&msg.content);
                if !text.trim().is_empty() {
                    let mut step = assistant_text_step(&text);
                    step.timestamp_ms = msg_ts;
                    steps.push(step);
                }
                for tc in &msg.tool_calls {
                    let tc_ts = tc.timestamp.as_deref().and_then(parse_iso_ms).or(msg_ts);
                    let input_pretty = pretty_json(&tc.args);
                    let mut use_step = tool_use_step(&tc.id, &tc.name, &input_pretty);
                    use_step.timestamp_ms = tc_ts;
                    steps.push(use_step);
                    let result_text = extract_gemini_tool_result(&tc.result);
                    let mut res_step =
                        tool_result_step(&tc.id, &result_text, Some(&tc.name), Some(&input_pretty));
                    res_step.timestamp_ms = tc_ts;
                    steps.push(res_step);
                }
                if steps.len() > first_idx {
                    let usage = msg
                        .usage_metadata
                        .as_ref()
                        .map(GeminiUsage::usage)
                        .or_else(|| msg.tokens.as_ref().map(GeminiCliTokens::usage))
                        .unwrap_or_default();
                    attach_usage_to_first(&mut steps, first_idx, msg.model.as_deref(), &usage);
                }
            }
            _ => {}
        }
    }
    compute_durations(&mut steps);
    Ok(steps)
}

// Gemini message.content is polymorphic:
//   - a bare string for assistant messages
//   - a list of {text: "..."} objects for user messages
//   - sometimes empty/null when toolCalls are the real payload
fn extract_message_text(content: &serde_json::Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

// Gemini toolCall.result is a list of wrappers:
//   [{functionResponse: {id, name, response: {output: "..."}}}, ...]
// Extract the first output string if possible; fall back to pretty-printed JSON
// so the detail pane always has something useful.
fn extract_gemini_tool_result(result: &serde_json::Value) -> String {
    if let Some(arr) = result.as_array() {
        for item in arr {
            if let Some(output) = item
                .get("functionResponse")
                .and_then(|fr| fr.get("response"))
                .and_then(|r| r.get("output"))
                .and_then(|o| o.as_str())
            {
                return output.to_string();
            }
        }
    }
    if let Some(s) = result.as_str() {
        return s.to_string();
    }
    if result.is_null() {
        return String::new();
    }
    pretty_json(result)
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

    #[test]
    fn parses_user_and_assistant_messages() {
        let json = r#"{
            "sessionId": "s1",
            "messages": [
                {"type": "user", "id": "m1", "content": [{"text": "hello"}]},
                {"type": "gemini", "id": "m2", "content": "hi there"}
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].kind, StepKind::UserText);
        assert!(steps[0].detail.contains("hello"));
        assert_eq!(steps[1].kind, StepKind::AssistantText);
        assert!(steps[1].detail.contains("hi there"));
    }

    #[test]
    fn splits_toolcall_into_tool_use_and_tool_result() {
        let json = r#"{
            "sessionId": "s1",
            "messages": [
                {
                    "type": "gemini",
                    "id": "m1",
                    "content": "Let me list the files.",
                    "toolCalls": [
                        {
                            "id": "tc1",
                            "name": "list_directory",
                            "args": {"dir_path": "."},
                            "result": [{"functionResponse": {"id": "tc1", "name": "list_directory", "response": {"output": "file1\nfile2"}}}]
                        }
                    ]
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].kind, StepKind::AssistantText);
        assert!(steps[0].detail.contains("list the files"));
        assert_eq!(steps[1].kind, StepKind::ToolUse);
        assert!(steps[1].label.contains("list_directory"));
        assert!(steps[1].detail.contains("dir_path"));
        assert_eq!(steps[2].kind, StepKind::ToolResult);
        assert!(steps[2].label.contains("list_directory"));
        assert!(steps[2].detail.contains("Tool: list_directory"));
        assert!(steps[2].detail.contains("Input:"));
        assert!(steps[2].detail.contains("Result:"));
        assert!(steps[2].detail.contains("file1"));
    }

    #[test]
    fn skips_empty_assistant_content_when_only_toolcalls() {
        let json = r#"{
            "sessionId": "s1",
            "messages": [
                {
                    "type": "gemini",
                    "id": "m1",
                    "content": "",
                    "toolCalls": [
                        {"id": "tc1", "name": "Read", "args": {}, "result": []}
                    ]
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        // Empty text is skipped, tool_use + tool_result still emitted
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].kind, StepKind::ToolUse);
        assert_eq!(steps[1].kind, StepKind::ToolResult);
    }

    #[test]
    fn skips_info_messages() {
        let json = r#"{
            "sessionId": "s1",
            "messages": [
                {"type": "info", "id": "m1", "content": "Request cancelled."},
                {"type": "user", "id": "m2", "content": [{"text": "retry"}]}
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].kind, StepKind::UserText);
    }

    #[test]
    fn parses_usagemetadata_and_model_on_gemini_message() {
        let json = r#"{
            "sessionId":"s1",
            "messages":[
                {
                    "type":"gemini",
                    "content":"hello",
                    "model":"gemini-2-5-pro",
                    "usageMetadata":{"promptTokenCount":80,"candidatesTokenCount":40,"cachedContentTokenCount":20}
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].model.as_deref(), Some("gemini-2-5-pro"));
        // promptTokenCount includes the 20 cached; agx stores uncached input.
        assert_eq!(steps[0].tokens_in, Some(60));
        assert_eq!(steps[0].tokens_out, Some(40));
        assert_eq!(steps[0].cache_read, Some(20));
    }

    #[test]
    fn usage_attaches_to_text_when_both_text_and_toolcalls() {
        // Gemini message with text + tool calls — usage goes on the first
        // step (text), not the tool steps.
        let json = r#"{
            "sessionId":"s1",
            "messages":[
                {
                    "type":"gemini",
                    "content":"preamble",
                    "model":"gemini-2-5-pro",
                    "usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":25},
                    "toolCalls":[
                        {"id":"tc1","name":"ls","args":{},"result":[]}
                    ]
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].tokens_in, Some(50));
        assert_eq!(steps[1].tokens_in, None);
        assert_eq!(steps[2].tokens_in, None);
    }

    #[test]
    fn falls_back_to_pretty_json_for_nonstandard_tool_result() {
        let json = r#"{
            "sessionId": "s1",
            "messages": [
                {
                    "type": "gemini",
                    "id": "m1",
                    "content": "",
                    "toolCalls": [
                        {"id": "tc1", "name": "weird", "args": {}, "result": {"some": "object"}}
                    ]
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps.len(), 2);
        assert!(steps[1].detail.contains("some"));
    }

    #[test]
    fn parses_gemini_cli_tokens_object() {
        // What Gemini CLI writes instead of `usageMetadata`. `input`
        // includes `cached`; `thoughts` bill as output.
        let json = r#"{
            "sessionId":"s1",
            "messages":[
                {
                    "type":"gemini",
                    "content":"hello",
                    "model":"gemini-3-flash-preview",
                    "tokens":{"input":7524,"output":54,"cached":1000,"thoughts":19,"tool":0,"total":7597}
                }
            ]
        }"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps[0].tokens_in, Some(6524));
        assert_eq!(steps[0].cache_read, Some(1000));
        assert_eq!(steps[0].tokens_out, Some(73));
        assert!(steps[0].cost_usd().is_some());
    }

    #[test]
    fn gemini_cli_tool_tokens_count_as_input() {
        let json = r#"{"sessionId":"s1","messages":[{"type":"gemini","content":"hi",
            "tokens":{"input":100,"output":10,"cached":40,"thoughts":5,"tool":30}}]}"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        assert_eq!(steps[0].tokens_in, Some(90));
        assert_eq!(steps[0].cache_read, Some(40));
        assert_eq!(steps[0].tokens_out, Some(15));
    }

    #[test]
    fn usagemetadata_counts_thoughts_and_tool_use_prompt() {
        let json = r#"{"sessionId":"s1","messages":[{"type":"gemini","content":"hi",
            "usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":10,
                "cachedContentTokenCount":40,"thoughtsTokenCount":25,
                "toolUsePromptTokenCount":30}}]}"#;
        let f = write_file(json);
        let steps = load(f.path()).unwrap();
        // 100 prompt + 30 tool-use prompt - 40 cached.
        assert_eq!(steps[0].tokens_in, Some(90));
        assert_eq!(steps[0].cache_read, Some(40));
        // 10 candidates + 25 thoughts, both at the output rate.
        assert_eq!(steps[0].tokens_out, Some(35));
    }
}
