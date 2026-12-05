use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Entry {
    User(UserEntry),
    Assistant(AssistantEntry),
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UserEntry {
    // Parsed but only read by tests + reserved for future tree-walking
    // (parent_uuid). timestamp + message are actively read from
    // timeline::build().
    #[allow(dead_code)]
    pub uuid: String,
    #[serde(rename = "parentUuid")]
    #[allow(dead_code)]
    pub parent_uuid: Option<String>,
    pub timestamp: Option<String>,
    pub message: UserMessage,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UserMessage {
    /// Reserved for future role-aware rendering; serde parses it but
    /// no reader currently exists.
    #[allow(dead_code)]
    pub role: String,
    pub content: UserContent,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum UserContent {
    Text(String),
    Items(Vec<UserContentItem>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserContentItem {
    Text {
        text: String,
    },
    ToolResult {
        tool_use_id: String,
        /// Optional in the Anthropic API; absent for empty results.
        #[serde(default, deserialize_with = "crate::timeline::null_as_default")]
        content: ToolResultContent,
        #[serde(default)]
        is_error: Option<bool>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Items(Vec<serde_json::Value>),
}

impl Default for ToolResultContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantEntry {
    #[allow(dead_code)]
    pub uuid: String,
    #[serde(rename = "parentUuid")]
    #[allow(dead_code)]
    pub parent_uuid: Option<String>,
    pub timestamp: Option<String>,
    pub message: AssistantMessage,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantMessage {
    /// API response id (e.g. "`msg_01`..."). Claude Code writes one JSONL
    /// line per content block, and every line from the same response
    /// repeats this id along with the full `usage` — `timeline::build`
    /// uses it to attach usage only once per response.
    #[serde(default)]
    pub id: Option<String>,
    #[allow(dead_code)]
    pub role: String,
    pub content: Vec<AssistantContentItem>,
    /// Model name (e.g. "claude-opus-4-6"). Optional — older sessions may not
    /// include it at the message level.
    #[serde(default)]
    pub model: Option<String>,
    /// Usage counters for this assistant response. Applies to the whole
    /// message, not per-content-item.
    #[serde(default)]
    pub usage: Option<ClaudeUsage>,
}

/// Claude Code's usage shape, mirrored from Anthropic API responses.
#[derive(Debug, Clone, Deserialize)]
pub struct ClaudeUsage {
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    /// Per-TTL split of `cache_creation_input_tokens`.
    #[serde(default)]
    pub cache_creation: Option<ClaudeCacheCreation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClaudeCacheCreation {
    #[serde(default)]
    pub ephemeral_5m_input_tokens: Option<u64>,
    #[serde(default)]
    pub ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantContentItem {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    #[serde(other)]
    Other,
}

pub fn load(path: &Path) -> Result<Vec<Entry>> {
    // Line-stream via BufReader so we never hold the whole file in memory
    // as a single String — a Claude Code session can be 50MB+ of JSONL,
    // and the old `read_to_string` + `.lines()` path materialized the
    // entire buffer just to iterate over it. BufReader keeps the working
    // set bounded by the longest single line (typically a few KB) while
    // still giving us accurate line-number context for format-drift
    // error messages.
    //
    // Lines are read as raw bytes and decoded lossily: one stray non-UTF-8
    // byte (a mis-encoded paste in a tool result) shouldn't fail the whole
    // session — `format::detect` already routes such files here.
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    let file =
        File::open(path).with_context(|| format!("opening session file: {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut entries = Vec::with_capacity(1024);
    let mut buf = Vec::new();
    for i in 0.. {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .with_context(|| format!("reading line {} of session file", i + 1))?;
        if n == 0 {
            break;
        }
        // The first line may open with a UTF-8 BOM.
        let line = String::from_utf8_lossy(if i == 0 {
            crate::timeline::strip_utf8_bom(&buf)
        } else {
            &buf
        });
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Entry>(&line) {
            Ok(entry) => entries.push(entry),
            // A session that is still being written, or whose writer was
            // killed, can end mid-record. Keep everything before it.
            Err(e) if e.is_eof() && !buf.ends_with(b"\n") && !entries.is_empty() => break,
            Err(e) => {
                return Err(e).with_context(|| format!("parsing line {} of session file", i + 1));
            }
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_user_message() {
        let line = r#"{"type":"user","uuid":"u1","parentUuid":null,"timestamp":"2026-04-11T00:00:00Z","message":{"role":"user","content":"hello"}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::User(u) = entry else {
            panic!("expected user");
        };
        assert!(matches!(u.message.content, UserContent::Text(ref s) if s == "hello"));
    }

    #[test]
    fn parses_tool_result_user_message() {
        let line = r#"{"type":"user","uuid":"u2","parentUuid":"u1","timestamp":"2026-04-11T00:00:01Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"output"}]}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::User(u) = entry else {
            panic!("expected user");
        };
        let UserContent::Items(items) = u.message.content else {
            panic!("expected items");
        };
        assert_eq!(items.len(), 1);
        assert!(
            matches!(&items[0], UserContentItem::ToolResult { tool_use_id, .. } if tool_use_id == "t1")
        );
    }

    #[test]
    fn parses_assistant_with_tool_use() {
        let line = r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","timestamp":"2026-04-11T00:00:02Z","message":{"role":"assistant","content":[{"type":"text","text":"thinking..."},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/tmp/x"}}]}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::Assistant(a) = entry else {
            panic!("expected assistant");
        };
        assert_eq!(a.message.content.len(), 2);
        assert!(
            matches!(&a.message.content[1], AssistantContentItem::ToolUse { name, .. } if name == "Read")
        );
    }

    #[test]
    fn unknown_top_level_type_becomes_other() {
        let line = r#"{"type":"permission-mode","permissionMode":"default","sessionId":"s1"}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        assert!(matches!(entry, Entry::Other));
    }

    #[test]
    fn parses_usage_and_model_on_assistant_message() {
        let line = r#"{"type":"assistant","uuid":"a1","parentUuid":null,"timestamp":null,"message":{"role":"assistant","model":"claude-opus-4-6","usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":10,"cache_read_input_tokens":200},"content":[{"type":"text","text":"hi"}]}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::Assistant(a) = entry else {
            panic!("expected assistant");
        };
        assert_eq!(a.message.model.as_deref(), Some("claude-opus-4-6"));
        let u = a.message.usage.as_ref().unwrap();
        assert_eq!(u.input_tokens, Some(100));
        assert_eq!(u.output_tokens, Some(50));
        assert_eq!(u.cache_creation_input_tokens, Some(10));
        assert!(u.cache_creation.is_none());
        assert_eq!(u.cache_read_input_tokens, Some(200));
    }

    #[test]
    fn assistant_message_without_usage_parses_cleanly() {
        let line = r#"{"type":"assistant","uuid":"a1","parentUuid":null,"timestamp":null,"message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::Assistant(a) = entry else {
            panic!("expected assistant");
        };
        assert!(a.message.usage.is_none());
        assert!(a.message.model.is_none());
    }

    #[test]
    fn load_tolerates_invalid_utf8_inside_a_line() {
        // A stray non-UTF-8 byte in one string value must not fail the
        // whole session; it decodes as U+FFFD.
        use std::io::Write;
        let mut bytes = br#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"ok"}}"#.to_vec();
        bytes.push(b'\n');
        bytes.extend_from_slice(
            br#"{"type":"user","uuid":"u2","parentUuid":"u1","message":{"role":"user","content":"bad "#,
        );
        bytes.push(0xff);
        bytes.extend_from_slice(b"\"}}\n");
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(&bytes).unwrap();
        let entries = load(f.path()).unwrap();
        assert_eq!(entries.len(), 2);
        let Entry::User(u) = &entries[1] else {
            panic!("expected user");
        };
        assert!(matches!(&u.message.content, UserContent::Text(s) if s == "bad \u{fffd}"));
    }

    #[test]
    fn unknown_assistant_content_item_becomes_other() {
        let line = r#"{"type":"assistant","uuid":"a2","parentUuid":null,"timestamp":null,"message":{"role":"assistant","content":[{"type":"thinking","content":"hmm"}]}}"#;
        let entry: Entry = serde_json::from_str(line).unwrap();
        let Entry::Assistant(a) = entry else {
            panic!("expected assistant");
        };
        assert_eq!(a.message.content.len(), 1);
        assert!(matches!(&a.message.content[0], AssistantContentItem::Other));
    }

    #[test]
    fn parses_cache_creation_ttl_split() {
        let line = r#"{"type":"assistant","uuid":"a1","message":{"role":"assistant","model":"claude-opus-5-5","usage":{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":30,"cache_read_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":30}},"content":[{"type":"text","text":"hi"}]}}"#;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        std::io::Write::write_all(&mut f, line.as_bytes()).unwrap();
        let steps = crate::timeline::build(&load(f.path()).unwrap());
        assert_eq!(steps[0].cache_create, Some(30));
        assert_eq!(steps[0].cache_create_1h, Some(30));
    }

    fn load_text(content: &[u8]) -> Result<Vec<Entry>> {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), content).unwrap();
        load(f.path())
    }

    const USER: &str =
        r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}"#;

    #[test]
    fn unfinished_last_line_keeps_earlier_entries() {
        let cut = format!("{USER}\n{}", &USER[..40]);
        assert_eq!(load_text(cut.as_bytes()).unwrap().len(), 1);
        // A truncated record in the middle is still a parse error.
        let middle = format!("{USER}\n{}\n{USER}\n", &USER[..40]);
        assert!(load_text(middle.as_bytes()).is_err());
    }

    #[test]
    fn tool_result_without_content_parses() {
        let line = r#"{"type":"user","uuid":"u2","parentUuid":"u1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":true}]}}"#;
        let entries = load_text(line.as_bytes()).unwrap();
        let steps = crate::timeline::build(&entries);
        assert_eq!(steps[0].is_error, Some(true));
    }
}
