use crate::BoxErr;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::sync::OnceLock;

/// A single part of a message's content.
#[derive(Clone, Debug, PartialEq)]
pub enum ContentPart {
    Text(String),
    Image {
        /// Raw image bytes (PNG, JPEG, GIF, WebP).
        data: Vec<u8>,
        /// MIME type, e.g. "image/png".
        mime_type: String,
    },
    /// A file the person attached, saved in the workspace. `path` is
    /// relative to the workspace. The model is told it in one line zorp
    /// writes; [`Message::text`] leaves it out, because that is what the
    /// person said, and the recall index, titles and memory all read it.
    File {
        path: String,
    },
}

/// Lazily-populated serialization caches for one message. Messages are
/// immutable once pushed to the transcript, so each provider body shape and
/// each image's base64 encoding is computed once and reused every turn.
/// Cleared via `Message::invalidate_body_cache` when a message is rewritten
/// (history elision). Equality ignores the cache: two messages with the same
/// content compare equal whether or not either has been serialized.
#[derive(Clone, Debug, Default)]
pub struct BodyCache {
    pub(crate) openai: OnceLock<Value>,
    pub(crate) anthropic: OnceLock<Value>,
    pub(crate) images: OnceLock<Vec<String>>,
}

impl PartialEq for BodyCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// A single chat message in the running transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: String,
    pub content: Vec<ContentPart>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    pub reasoning_content: Option<String>,
    pub(crate) body_cache: BodyCache,
}

impl Message {
    fn plain(role: &str, content: impl Into<String>) -> Self {
        Message {
            role: role.into(),
            content: vec![ContentPart::Text(content.into())],
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        }
    }

    pub fn system(c: impl Into<String>) -> Self {
        Message::plain("system", c)
    }

    pub fn user(c: impl Into<String>) -> Self {
        Message::plain("user", c)
    }

    pub fn assistant(c: impl Into<String>) -> Self {
        Message::plain("assistant", c)
    }

    pub fn assistant_with_calls(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Message {
            role: "assistant".into(),
            content: vec![ContentPart::Text(content.into())],
            tool_calls,
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Message {
            role: "tool".into(),
            content: vec![ContentPart::Text(content.into())],
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            reasoning_content: None,
            body_cache: BodyCache::default(),
        }
    }

    pub fn user_multimodal(parts: Vec<ContentPart>) -> Self {
        Message {
            role: "user".into(),
            content: parts,
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        }
    }

    /// Concatenate all text parts. Borrows when the message has zero or one
    /// text part, which is every message in practice.
    pub fn text(&self) -> Cow<'_, str> {
        let mut texts = self.content.iter().filter_map(|p| match p {
            ContentPart::Text(t) => Some(t.as_str()),
            _ => None,
        });
        let Some(first) = texts.next() else {
            return Cow::Borrowed("");
        };
        match texts.next() {
            None => Cow::Borrowed(first),
            Some(second) => {
                let mut joined = String::with_capacity(first.len() + second.len());
                joined.push_str(first);
                joined.push_str(second);
                for t in texts {
                    joined.push_str(t);
                }
                Cow::Owned(joined)
            }
        }
    }

    /// Workspace paths of the files attached to this message, in order.
    pub fn attached_paths(&self) -> impl Iterator<Item = &str> {
        self.content.iter().filter_map(|p| match p {
            ContentPart::File { path } => Some(path.as_str()),
            _ => None,
        })
    }

    /// The text a model is sent: [`Message::text`], then one line per
    /// attached file.
    pub(crate) fn model_text(&self) -> Cow<'_, str> {
        let lines: Vec<String> = self.attached_paths().map(attached_line).collect();
        if lines.is_empty() {
            return self.text();
        }
        Cow::Owned(format!("{}\n\n{}", self.text(), lines.join("\n")))
    }

    /// This message with its images taken out and a line saying so, for a
    /// model that refused them.
    pub(crate) fn without_images(&self) -> Message {
        if !self.has_images() {
            return self.clone();
        }
        let mut m = self.clone();
        m.invalidate_body_cache();
        m.content
            .retain(|p| !matches!(p, ContentPart::Image { .. }));
        m.content.push(ContentPart::Text(
            "\n\n[An image was sent here. This model does not accept images, so it was left out.]"
                .into(),
        ));
        m
    }

    /// Base64 encodings of this message's image parts, in part order. Encoded
    /// once and shared by every provider body builder.
    pub(crate) fn image_b64(&self) -> &[String] {
        self.body_cache.images.get_or_init(|| {
            use base64::Engine;
            self.content
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Image { data, .. } => {
                        Some(base64::engine::general_purpose::STANDARD.encode(data))
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// Drop every cached serialization. Must be called whenever a message's
    /// content is rewritten after it may have been serialized (history
    /// elision).
    pub(crate) fn invalidate_body_cache(&mut self) {
        self.body_cache = BodyCache::default();
    }

    /// Whether this message contains any image parts.
    pub fn has_images(&self) -> bool {
        self.content
            .iter()
            .any(|p| matches!(p, ContentPart::Image { .. }))
    }
}

/// What the model is told about one attached file. zorp's words, never the
/// person's and never stored as theirs.
pub(crate) fn attached_line(path: &str) -> String {
    format!("[Attached file, saved in the workspace at {path}]")
}

/// Additive reasoning metadata associated with a transcript message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageMetadata {
    pub requested_reasoning_mode: Option<crate::reasoning::ReasoningMode>,
    pub provider_reasoning_parameters: Option<Value>,
    pub reasoning_parameters_sent: Option<bool>,
    pub reasoning_content_available: Option<bool>,
    pub actual_reasoning_tokens: Option<u64>,
}

impl From<&crate::reasoning::CompletionTelemetry> for MessageMetadata {
    fn from(telemetry: &crate::reasoning::CompletionTelemetry) -> Self {
        Self {
            requested_reasoning_mode: telemetry.requested_reasoning_mode,
            provider_reasoning_parameters: telemetry.provider_reasoning_parameters.clone(),
            reasoning_parameters_sent: Some(telemetry.reasoning_parameters_sent),
            reasoning_content_available: Some(telemetry.reasoning_content_available),
            actual_reasoning_tokens: telemetry.actual_reasoning_tokens,
        }
    }
}

/// A source-compatible message paired with additive persistence metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageRecord {
    pub message: Message,
    pub metadata: MessageMetadata,
}

impl From<Message> for MessageRecord {
    fn from(message: Message) -> Self {
        Self {
            message,
            metadata: MessageMetadata::default(),
        }
    }
}

/// One requested tool call, normalized from the provider response.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Argument-object key carrying the raw argument string of a tool call whose
/// JSON arguments failed to parse. Paired with `MALFORMED_ARGS_ERROR_KEY`.
pub(crate) const MALFORMED_ARGS_KEY: &str = "__zorp_malformed_arguments";
/// Argument-object key carrying the JSON parse error for malformed arguments.
pub(crate) const MALFORMED_ARGS_ERROR_KEY: &str = "__zorp_arguments_parse_error";

impl ToolCall {
    /// If this call's arguments were an unparseable JSON string, return
    /// `(parse_error, raw_arguments)` so the agent loop can surface the
    /// failure to the model instead of dispatching garbage.
    pub(crate) fn malformed_arguments(&self) -> Option<(&str, &str)> {
        let obj = self.arguments.as_object()?;
        let raw = obj.get(MALFORMED_ARGS_KEY)?.as_str()?;
        let error = obj.get(MALFORMED_ARGS_ERROR_KEY)?.as_str()?;
        Some((error, raw))
    }

    /// Whether this is one of the two shell tools, the only calls whose
    /// command goes on the transcript line and whose `description` is read.
    fn is_shell(&self) -> bool {
        matches!(
            self.name.as_str(),
            "run_command" | "start_background_process"
        )
    }

    /// The name the transcript shows for this call.
    ///
    /// A shell call with a string `command` reads as the tool with the
    /// command in parentheses, `run_command(ls web/src)`, which is the form
    /// the browser splits back into a tool and a command. Every other call
    /// is its bare tool name. The live tool line and a reopened session's
    /// replay both come through here, so the two cannot drift.
    pub fn display_name(&self) -> String {
        match self.arguments.get("command").and_then(Value::as_str) {
            Some(command) if self.is_shell() => format!("{}({command})", self.name),
            _ => self.name.clone(),
        }
    }

    /// The model's own `description` of this call, when it is a shell call
    /// and gave one.
    ///
    /// Model-authored and display only. It is read for the two shell tools
    /// and no other, so a `description` in a `read_file` call's arguments
    /// is `None` here.
    pub fn description(&self) -> Option<&str> {
        if !self.is_shell() {
            return None;
        }
        self.arguments.get("description").and_then(Value::as_str)
    }
}

#[cfg(test)]
mod tool_call_tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: "c1".into(),
            name: name.into(),
            arguments,
        }
    }

    fn recover(content: &str) -> Option<Vec<ToolCall>> {
        recover_text_tool_calls(content, 7, &|name| {
            matches!(name, "read_file" | "write_file")
        })
    }

    #[test]
    fn a_text_tool_call_is_recovered_in_each_of_the_three_shapes() {
        let call = r#"{"name":"read_file","arguments":{"path":"a.txt"}}"#;
        for content in [
            format!("<tool_call>{call}</tool_call>"),
            format!("\n<tool_call>\n{call}\n</tool_call>\n"),
            format!("```json\n{call}\n```"),
            format!("```\n{call}\n```"),
            format!("  {call}\n"),
        ] {
            let calls = recover(&content).unwrap_or_else(|| panic!("not recovered: {content}"));
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].name, "read_file");
            assert_eq!(calls[0].arguments, json!({"path": "a.txt"}));
            assert_eq!(calls[0].id, "text_call_7_0");
        }
    }

    #[test]
    fn several_tool_call_blocks_are_recovered_in_order_with_distinct_ids() {
        let calls = recover(
            "<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}</tool_call>\n\
             <tool_call>{\"name\":\"write_file\",\"arguments\":{\"path\":\"b\",\"content\":\"x\"}}</tool_call>",
        )
        .unwrap();
        let names: Vec<&str> = calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["read_file", "write_file"]);
        assert_ne!(calls[0].id, calls[1].id);
    }

    #[test]
    fn text_that_is_not_only_a_registered_call_recovers_nothing() {
        let call = r#"{"name":"read_file","arguments":{"path":"a.txt"}}"#;
        for content in [
            String::new(),
            "Just an answer.".to_string(),
            // Prose around a call is an example, not a call.
            format!("You could call it like this:\n```json\n{call}\n```"),
            format!("```json\n{call}\n```\nThat reads the file."),
            format!("<tool_call>{call}</tool_call> and then I will summarize."),
            format!("Sure. {call}"),
            // Not a registered tool.
            r#"{"name":"rm_rf","arguments":{}}"#.to_string(),
            // One unregistered name spoils the whole reply.
            format!(
                "<tool_call>{call}</tool_call><tool_call>{}</tool_call>",
                r#"{"name":"rm_rf","arguments":{}}"#
            ),
            // Wrong shapes: extra key, arguments not an object, no arguments.
            r#"{"name":"read_file","arguments":{"path":"a"},"note":"x"}"#.to_string(),
            r#"{"name":"read_file","arguments":"a.txt"}"#.to_string(),
            r#"{"name":"read_file"}"#.to_string(),
            r#"[{"name":"read_file","arguments":{}}]"#.to_string(),
            // Another language, an unclosed block, cut-off JSON.
            format!("```python\n{call}\n```"),
            format!("<tool_call>{call}"),
            r#"{"name":"read_file","arguments":{"path":"#.to_string(),
        ] {
            assert!(recover(&content).is_none(), "recovered: {content}");
        }
    }

    #[test]
    fn only_text_that_could_become_a_tool_call_is_held_back() {
        for held in [
            "",
            " ",
            "<",
            "<tool_",
            "<tool_call>{",
            "{",
            "`",
            "```",
            "```js",
            "```json\n",
            "```json\n{",
            "```\n{",
        ] {
            assert!(may_open_text_tool_call(held), "released: {held:?}");
        }
        for released in ["H", "<p>", "```python", "```json\n[", "``x", "Here: {"] {
            assert!(!may_open_text_tool_call(released), "held: {released:?}");
        }
    }

    /// A shell call names itself with its command in parentheses, the form
    /// the browser splits back apart, and carries its description.
    #[test]
    fn a_shell_call_with_a_command_names_itself_with_the_command() {
        let run = call(
            "run_command",
            json!({"command": "ls web/src", "description": "Listing files in web/src"}),
        );
        assert_eq!(run.display_name(), "run_command(ls web/src)");
        assert_eq!(run.description(), Some("Listing files in web/src"));
        let background = call(
            "start_background_process",
            json!({"command": "npm run dev"}),
        );
        assert_eq!(
            background.display_name(),
            "start_background_process(npm run dev)"
        );
    }

    /// Any other tool is its bare name and has no description, even when
    /// the model put one in its arguments.
    #[test]
    fn another_tool_is_its_bare_name_with_no_description() {
        let read = call(
            "read_file",
            json!({"path": "a.txt", "description": "Reading a.txt"}),
        );
        assert_eq!(read.display_name(), "read_file");
        assert_eq!(read.description(), None);
    }

    /// A shell call the model did not describe has none, and one with no
    /// command is its bare name.
    #[test]
    fn a_shell_call_without_a_description_has_none() {
        assert_eq!(
            call("run_command", json!({"command": "ls"})).description(),
            None
        );
        assert_eq!(call("run_command", json!({})).display_name(), "run_command");
    }
}

/// The assistant's turn: free text plus any tool calls it requested.
#[derive(Clone, Debug, PartialEq)]
pub struct AssistantMessage {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub reasoning_content: Option<String>,
}

/// An assistant turn plus additive metadata from the options-aware completion path.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelCompletion {
    pub message: AssistantMessage,
    pub telemetry: crate::reasoning::CompletionTelemetry,
}

impl From<AssistantMessage> for ModelCompletion {
    fn from(message: AssistantMessage) -> Self {
        let reasoning_content_available = message
            .reasoning_content
            .as_deref()
            .is_some_and(|reasoning| !reasoning.trim().is_empty());
        Self {
            message,
            telemetry: crate::reasoning::CompletionTelemetry {
                reasoning_content_available,
                ..crate::reasoning::CompletionTelemetry::default()
            },
        }
    }
}

#[cfg(test)]
mod completion_conversion_tests {
    use super::*;

    fn assistant(reasoning_content: Option<&str>) -> AssistantMessage {
        AssistantMessage {
            content: "answer".into(),
            tool_calls: Vec::new(),
            finish_reason: "stop".into(),
            reasoning_content: reasoning_content.map(str::to_string),
        }
    }

    #[test]
    fn conversion_marks_nonblank_reasoning_content_available() {
        let completion = ModelCompletion::from(assistant(Some("reasoning trace")));

        assert!(completion.telemetry.reasoning_content_available);
    }

    #[test]
    fn conversion_does_not_mark_blank_reasoning_content_available() {
        for reasoning_content in [None, Some(""), Some("  \n\t ")] {
            let completion = ModelCompletion::from(assistant(reasoning_content));

            assert!(!completion.telemetry.reasoning_content_available);
        }
    }
}

pub fn extract_think_tags(content: &str) -> (Option<String>, String) {
    if let Some(start) = content.find("<think>") {
        if let Some(end) = content.find("</think>") {
            if start < end {
                let reasoning = content[start + 7..end].trim().to_string();
                let cleaned_content = format!("{}{}", &content[..start], &content[end + 8..])
                    .trim()
                    .to_string();
                return (
                    (!reasoning.is_empty()).then_some(reasoning),
                    cleaned_content,
                );
            }
        } else {
            let reasoning = content[start + 7..].trim().to_string();
            let cleaned_content = content[..start].trim().to_string();
            return (
                (!reasoning.is_empty()).then_some(reasoning),
                cleaned_content,
            );
        }
    }
    (None, content.to_string())
}

/// Parse an OpenAI-compatible buffered chat response (native tool-call protocol)
/// into a normalized AssistantMessage. Content absent/null -> ""; tool_calls absent -> [].
pub fn parse_assistant(resp: &Value) -> Result<AssistantMessage, BoxErr> {
    parse_assistant_completion(resp).map(|completion| completion.message)
}

/// Recover tool calls a model wrote as text instead of in `tool_calls`.
///
/// Small local models sometimes put the call in the reply content, and then
/// nothing runs. The rule is strict on purpose, because a JSON example inside
/// a normal answer must never be executed. A reply is recovered only when the
/// whole trimmed content is the call or calls and nothing else, in one of
/// three shapes:
///
/// 1. one or more `<tool_call>{...}</tool_call>` blocks with only whitespace
///    between them,
/// 2. exactly one fenced block, with no language or `json`,
/// 3. exactly one bare JSON object.
///
/// Each object must have exactly two keys, a string `name` that `registered`
/// accepts and an object `arguments`. It is all or nothing: one word of
/// prose, an extra key, or one unregistered name recovers nothing. The caller
/// asks only when the reply carried no native calls and was not cut off, and
/// sends what comes back through the same policy and approval path as a
/// native call. See docs/DECISIONS.md (2026-12-22).
pub(crate) fn recover_text_tool_calls(
    content: &str,
    id_seed: usize,
    registered: &dyn Fn(&str) -> bool,
) -> Option<Vec<ToolCall>> {
    let text = content.trim();
    let mut bodies = Vec::new();
    if text.starts_with("<tool_call>") {
        let mut rest = text;
        while !rest.is_empty() {
            let (body, after) = rest
                .strip_prefix("<tool_call>")?
                .split_once("</tool_call>")?;
            bodies.push(body);
            rest = after.trim_start();
        }
    } else if let Some(fenced) = text.strip_prefix("```") {
        let body = fenced.strip_suffix("```")?;
        bodies.push(body.strip_prefix("json").unwrap_or(body));
    } else {
        bodies.push(text);
    }
    bodies
        .iter()
        .enumerate()
        .map(|(index, body)| {
            let value: Value = serde_json::from_str(body.trim()).ok()?;
            let object = value.as_object()?;
            let name = object.get("name")?.as_str()?;
            let arguments = object.get("arguments")?;
            if object.len() != 2 || !arguments.is_object() || !registered(name) {
                return None;
            }
            Some(ToolCall {
                id: format!("text_call_{id_seed}_{index}"),
                name: name.to_string(),
                arguments: arguments.clone(),
            })
        })
        .collect()
}

/// Whether the visible text so far could still turn out to be a text tool
/// call, so the loop holds it back from the renderer until the reply ends.
///
/// Held: nothing yet, a `<tool_call>` opening, a `{`, or a bare or `json`
/// fence whose body is empty or opens with `{`. A fence in any other language
/// is released at once.
// ponytail: an answer that opens with `{` or a json fence reaches the browser
// in one piece instead of streaming; narrow this if anybody notices.
pub(crate) fn may_open_text_tool_call(seen: &str) -> bool {
    let text = seen.trim_start();
    if "<tool_call>".starts_with(text) || text.starts_with("<tool_call>") || text.starts_with('{') {
        return true;
    }
    let Some(body) = text.strip_prefix("```") else {
        return "```".starts_with(text);
    };
    let after_language = body.strip_prefix("json").unwrap_or(body).trim_start();
    "json".starts_with(body) || after_language.is_empty() || after_language.starts_with('{')
}

/// Parse an assistant turn with response-derived completion telemetry.
pub fn parse_assistant_completion(resp: &Value) -> Result<ModelCompletion, BoxErr> {
    let choice = resp
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .ok_or("no choices in response")?;
    let message = choice.get("message").ok_or("no message in choice")?;
    let content_raw = message
        .get("content")
        .and_then(|c| c.as_str())
        .unwrap_or("")
        .to_string();
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|f| f.as_str())
        .unwrap_or("")
        .to_string();

    let mut reasoning_content = ["reasoning_content", "thinking", "reasoning"]
        .into_iter()
        .find_map(|field| {
            message
                .get(field)
                .and_then(Value::as_str)
                .filter(|reasoning| !reasoning.trim().is_empty())
                .map(str::to_string)
        });

    let (extracted_reasoning, content) = extract_think_tags(&content_raw);
    if reasoning_content.is_none() {
        reasoning_content = extracted_reasoning;
    }
    let reasoning_content_available = reasoning_content.is_some();

    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(|t| t.as_array()) {
        for call in calls {
            let id = call
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let func = call.get("function").ok_or("tool_call missing function")?;
            let name = func
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            // Native protocol encodes arguments as a JSON string; tolerate an object too.
            // A string that fails to parse keeps the raw text plus the parse
            // error so the loop can report the failure back to the model.
            let arguments = match func.get("arguments") {
                Some(Value::String(s)) => match serde_json::from_str(s) {
                    Ok(parsed) => parsed,
                    Err(e) => json!({
                        MALFORMED_ARGS_KEY: s,
                        MALFORMED_ARGS_ERROR_KEY: e.to_string(),
                    }),
                },
                Some(other) => other.clone(),
                None => Value::Null,
            };
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }

    Ok(ModelCompletion {
        message: AssistantMessage {
            content,
            tool_calls,
            finish_reason,
            reasoning_content,
        },
        telemetry: crate::reasoning::CompletionTelemetry {
            reasoning_content_available,
            actual_reasoning_tokens: crate::reasoning::parse_reasoning_tokens(resp),
            usage: crate::context_window::parse_token_usage(resp),
            ..crate::reasoning::CompletionTelemetry::default()
        },
    })
}

/// Serialize the transcript into an OpenAI-compatible request body. Each
/// message's JSON is cached on the message after its first serialization, so
/// only newly-appended messages are built on later turns.
pub fn messages_to_body(model: &str, messages: &[Message]) -> Value {
    let msgs: Vec<Value> = messages.iter().map(message_to_json).collect();
    json!({"model": model, "messages": msgs})
}

fn message_to_json(m: &Message) -> Value {
    m.body_cache
        .openai
        .get_or_init(|| build_message_json(m))
        .clone()
}

fn build_message_json(m: &Message) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("role".into(), json!(m.role));

    if m.has_images() {
        let encoded = m.image_b64();
        let mut image_idx = 0;
        let blocks: Vec<Value> = m
            .content
            .iter()
            .map(|part| match part {
                ContentPart::Text(t) => json!({"type": "text", "text": t}),
                ContentPart::File { path } => {
                    json!({"type": "text", "text": attached_line(path)})
                }
                ContentPart::Image { mime_type, .. } => {
                    let b64 = &encoded[image_idx];
                    image_idx += 1;
                    json!({
                        "type": "image_url",
                        "image_url": {
                            "url": format!("data:{};base64,{}", mime_type, b64)
                        }
                    })
                }
            })
            .collect();
        obj.insert("content".into(), Value::Array(blocks));
    } else {
        let text = m.model_text();
        let content = if let Some(reasoning) = &m.reasoning_content {
            format!("<think>\n{}\n</think>\n{}", reasoning, text)
        } else {
            text.into_owned()
        };
        obj.insert("content".into(), json!(content));
    }

    if !m.tool_calls.is_empty() {
        let calls: Vec<Value> = m
            .tool_calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": { "name": c.name, "arguments": c.arguments.to_string() }
                })
            })
            .collect();
        obj.insert("tool_calls".into(), Value::Array(calls));
    }
    if let Some(id) = &m.tool_call_id {
        obj.insert("tool_call_id".into(), json!(id));
    }
    Value::Object(obj)
}

/// Abstraction over "take the transcript, return the assistant's next message."
/// The real impl calls the model over HTTP; tests inject a scripted fake.
pub trait Model: Send + Sync {
    fn complete(&self, messages: &[Message], tools: &[Value]) -> Result<AssistantMessage, BoxErr>;

    /// Complete a turn, reporting visible text as it arrives.
    ///
    /// The default does not stream: it runs the buffered path and reports the
    /// finished answer as a single delta. That keeps every existing `Model`,
    /// including test doubles and the Anthropic provider, working unchanged
    /// while still satisfying a caller that wants deltas. Only providers that
    /// can genuinely stream override it.
    ///
    /// `on_delta` receives text a user may see. Reasoning never arrives here;
    /// see `streaming::ThinkGate` for why that distinction is load bearing.
    ///
    /// `cancel` lets a provider that genuinely streams give up on a response
    /// that is still arriving. The default ignores it, which is honest: a
    /// buffered call is one blocking request with nothing to check between,
    /// so there is no point in the middle of it to notice anything. See
    /// `streaming::stream_sse`.
    ///
    /// `on_wait` receives a sentence for the person when the provider sits out
    /// a long wait before asking again. The default never does.
    fn complete_streaming(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
        cancel: Option<&crate::sandbox::CancelToken>,
        on_wait: &mut dyn FnMut(&str),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ModelCompletion, BoxErr> {
        let _ = (cancel, on_wait);
        let completion = self.complete_with_options(messages, tools, options)?;
        if !completion.message.content.is_empty() {
            on_delta(&completion.message.content);
        }
        Ok(completion)
    }

    fn complete_with_options(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
    ) -> Result<ModelCompletion, BoxErr> {
        self.complete(messages, tools).map(|message| {
            let reasoning_content_available = message
                .reasoning_content
                .as_deref()
                .is_some_and(|reasoning| !reasoning.trim().is_empty());
            ModelCompletion {
                message,
                telemetry: crate::reasoning::CompletionTelemetry {
                    requested_reasoning_mode: options.reasoning_mode,
                    reasoning_content_available,
                    ..crate::reasoning::CompletionTelemetry::default()
                },
            }
        })
    }

    fn clone_box(&self) -> Box<dyn Model>;

    /// The model this client talks to, for the record.
    ///
    /// `None` when there is nothing meaningful to name, which is the
    /// default and covers every test double. aryabhatta records this as
    /// a condition, and a condition it invents would be worse than a
    /// condition it lacks: an experiment tagged with a model that was
    /// not used makes two runs look different when they were the same,
    /// and confounding is exactly what the search layer is looking for.
    fn identity(&self) -> Option<&str> {
        None
    }

    fn session_reasoning_mode(&self) -> Option<crate::reasoning::ReasoningMode> {
        None
    }

    fn set_session_reasoning_mode(
        &mut self,
        _mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<(), BoxErr> {
        Err("reasoning mode updates are not supported for this model".into())
    }
}

impl Clone for Box<dyn Model> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

/// The real model client: buffered `zorp_raw` against an OpenAI-compatible endpoint.
#[derive(Clone)]
pub struct HttpModel {
    pub url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub provider: crate::provider::Provider,
    /// The request's `max_tokens`. For Anthropic `None` uses
    /// `DEFAULT_ANTHROPIC_MAX_TOKENS`, because Anthropic requires one. For an
    /// OpenAI-compatible endpoint `None` sends nothing and the server's own
    /// cap applies. A fixed cap meant only for Anthropic goes through
    /// `Provider::anthropic_cap`. See docs/DECISIONS.md (2026-12-23).
    pub max_tokens: Option<u32>,
}

/// An HTTP model carrying an agent-level default without changing `HttpModel`'s public shape.
#[derive(Clone)]
pub struct ConfiguredHttpModel {
    inner: HttpModel,
    default_reasoning_mode: Option<crate::reasoning::ReasoningMode>,
}

impl HttpModel {
    /// The OpenAI-compatible request body, with `max_tokens` only when one
    /// was set.
    fn openai_body(&self, messages: &[Message], tools: &[Value]) -> Value {
        let mut body = messages_to_body(&self.model, messages);
        // The model's notes are added here, on the way out, so a conversation
        // that switches model sends the new model's notes on its next request
        // and the stored transcript never holds them.
        if let Some(first) = messages.first().filter(|m| m.role == "system") {
            if let Some(system) = crate::identity::with_model_notes(&first.text(), &self.model) {
                if body["messages"][0]["content"].is_string() {
                    body["messages"][0]["content"] = json!(system);
                }
            }
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }
        if let Some(max_tokens) = self.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        body
    }

    /// Build from the legacy core env config only.
    /// Use [`HttpModel::try_from_env`] to also validate and apply `ZORP_REASONING_MODE`.
    pub fn from_env() -> Self {
        let (base, key, model, _system) = zorp::env_config();
        HttpModel {
            url: zorp::join_url(&base, "chat/completions"),
            api_key: key,
            model,
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
    }

    /// Build from all model environment settings, including `ZORP_REASONING_MODE`.
    pub fn try_from_env() -> Result<ConfiguredHttpModel, BoxErr> {
        Self::from_env().try_with_env_reasoning_mode(None)
    }

    /// Apply the environment reasoning mode, falling back when it is not configured.
    pub fn try_with_env_reasoning_mode(
        self,
        fallback_reasoning_mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<ConfiguredHttpModel, BoxErr> {
        let default_reasoning_mode =
            crate::reasoning::parse_env_reasoning_mode()?.or(fallback_reasoning_mode);
        Ok(self.with_default_reasoning_mode(default_reasoning_mode))
    }

    pub fn with_default_reasoning_mode(
        self,
        default_reasoning_mode: Option<crate::reasoning::ReasoningMode>,
    ) -> ConfiguredHttpModel {
        ConfiguredHttpModel {
            inner: self,
            default_reasoning_mode,
        }
    }
}

impl ConfiguredHttpModel {
    pub fn session_reasoning_mode(&self) -> Option<crate::reasoning::ReasoningMode> {
        self.default_reasoning_mode
    }

    pub fn set_session_reasoning_mode(&mut self, mode: Option<crate::reasoning::ReasoningMode>) {
        self.default_reasoning_mode = mode;
    }
}

/// The `max_tokens` actually sent to Anthropic. Anthropic rejects any request
/// where `max_tokens <= thinking.budget_tokens`, so when thinking is enabled
/// the configured value is raised to the budget plus headroom for the visible
/// answer.
fn anthropic_max_tokens(
    configured: Option<u32>,
    reasoning_mode: Option<crate::reasoning::ReasoningMode>,
) -> u32 {
    let mut max_tokens = configured.unwrap_or(crate::provider::DEFAULT_ANTHROPIC_MAX_TOKENS);
    if let Some(budget) = reasoning_mode.and_then(crate::reasoning::anthropic_thinking_budget) {
        let budget = u32::try_from(budget).unwrap_or(u32::MAX - 1024);
        max_tokens = max_tokens.max(budget.saturating_add(1024));
    }
    max_tokens
}

fn effective_reasoning_mode(
    default_mode: Option<crate::reasoning::ReasoningMode>,
    options: &crate::reasoning::CompletionOptions,
) -> Option<crate::reasoning::ReasoningMode> {
    options.reasoning_mode.or(default_mode)
}

#[cfg(feature = "otel")]
fn record_reasoning_request_fields(
    span: &tracing::Span,
    reasoning_mode: Option<crate::reasoning::ReasoningMode>,
    provider_reasoning_parameters: &Option<Value>,
    reasoning_parameters_sent: bool,
) {
    if let Some(mode) = reasoning_mode {
        span.record("zorp.requested_reasoning_mode", mode.effort_str());
    }
    if let Some(parameters) = provider_reasoning_parameters {
        span.record("zorp.provider_reasoning_parameters", parameters.to_string());
    }
    span.record("zorp.reasoning_parameters_sent", reasoning_parameters_sent);
}

impl Model for HttpModel {
    fn clone_box(&self) -> Box<dyn Model> {
        Box::new(self.clone())
    }

    fn identity(&self) -> Option<&str> {
        // Empty is not a name. An endpoint that was configured without
        // one records no condition rather than a blank one, because a
        // blank string would group every such run together as though
        // they shared a model.
        Some(self.model.as_str()).filter(|m| !m.trim().is_empty())
    }

    fn complete(&self, messages: &[Message], tools: &[Value]) -> Result<AssistantMessage, BoxErr> {
        self.complete_with_options(
            messages,
            tools,
            &crate::reasoning::CompletionOptions::default(),
        )
        .map(|completion| completion.message)
    }

    fn complete_streaming(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
        cancel: Option<&crate::sandbox::CancelToken>,
        on_wait: &mut dyn FnMut(&str),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ModelCompletion, BoxErr> {
        // Anthropic's streaming protocol is a different set of events and is
        // its own piece of work. Until it exists, that provider takes the
        // buffered path and behaves exactly as it does today rather than
        // half-streaming. It is therefore not interruptible either; the run
        // stops when the call returns.
        if !matches!(self.provider, crate::provider::Provider::OpenAiCompatible) {
            let completion = self.complete_with_options(messages, tools, options)?;
            if !completion.message.content.is_empty() {
                on_delta(&completion.message.content);
            }
            return Ok(completion);
        }

        let mut body = self.openai_body(messages, tools);
        let provider_reasoning_parameters =
            crate::reasoning::apply_reasoning_mode(&mut body, &self.url, options.reasoning_mode);
        let reasoning_parameters_sent = provider_reasoning_parameters.is_some();
        body["stream"] = json!(true);
        // Ask for the usage block that a non-streamed response carries, so
        // reasoning-token telemetry does not quietly become zero the moment
        // streaming is switched on. Providers that do not know the option
        // ignore it.
        body["stream_options"] = json!({ "include_usage": true });

        let auth = self.api_key.as_ref().map(|k| format!("Bearer {k}"));
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(a) = &auth {
            headers.push(("Authorization", a.as_str()));
        }

        let mut accumulator = crate::streaming::DeltaAccumulator::new();
        // The read runs on zorp's own stop token, so zorp can end it (a reply
        // past the reasoning cap, or one whose reasoning is looping) without
        // raising the caller's, which would end the run as cancelled. A
        // helper copies the caller's cancel across while the read lasts, so
        // a stop is still seen when no payload is arriving.
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let cap = crate::identity::reasoning_cap(&self.model);
        let caller_cancelled = || cancel.is_some_and(|c| c.load(SeqCst));
        let stop: crate::sandbox::CancelToken =
            std::sync::Arc::new(AtomicBool::new(caller_cancelled()));
        let read_done = AtomicBool::new(false);
        let mut stopped: Option<&'static str> = None;
        let streamed = std::thread::scope(|scope| {
            if let Some(cancel) = cancel {
                let (stop, read_done) = (&stop, &read_done);
                scope.spawn(move || {
                    while !read_done.load(SeqCst) {
                        if cancel.load(SeqCst) {
                            stop.store(true, SeqCst);
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                });
            }
            let streamed = crate::streaming::stream_sse(
                &self.url,
                &headers,
                body,
                Some(&stop),
                on_wait,
                &mut |payload| {
                    if let Some(visible) = accumulator.apply(payload) {
                        on_delta(&visible);
                    }
                    if stopped.is_none() {
                        if cap.is_some_and(|cap| accumulator.reasoning_before_acting() > cap) {
                            stopped = Some(crate::streaming::REASONING_CAP);
                        } else if accumulator.reasoning_is_looping() {
                            stopped = Some(crate::streaming::REASONING_LOOP);
                        }
                    }
                    if stopped.is_some() || caller_cancelled() {
                        stop.store(true, SeqCst);
                    }
                },
            );
            read_done.store(true, SeqCst);
            streamed
        });
        if let Some(reason) = stopped.filter(|_| !caller_cancelled()) {
            if reason == crate::streaming::REASONING_CAP {
                eprintln!(
                    "zorp-agent: {} reasoned past {} characters without acting; \
                     stopped reading the reply",
                    self.model,
                    cap.unwrap_or_default()
                );
            } else {
                eprintln!(
                    "zorp-agent: {}'s reasoning was repeating the same lines without acting; \
                     stopped reading the reply",
                    self.model
                );
            }
            let mut completion = accumulator.finish_stopped(reason)?;
            completion.telemetry.requested_reasoning_mode = options.reasoning_mode;
            completion.telemetry.provider_reasoning_parameters = provider_reasoning_parameters;
            completion.telemetry.reasoning_parameters_sent = reasoning_parameters_sent;
            return Ok(completion);
        }
        let outcome = streamed?;
        let mut completion = match outcome {
            crate::streaming::StreamOutcome::Streamed => accumulator.finish()?,
            // The endpoint ignored `stream` and answered with a document.
            // Parse it the ordinary way and report it as one delta, so a
            // provider that cannot stream still produces an answer instead of
            // an eerie silence.
            crate::streaming::StreamOutcome::Buffered(response) => {
                let completion = parse_assistant_completion(&response)?;
                if !completion.message.content.is_empty() {
                    on_delta(&completion.message.content);
                }
                completion
            }
        };
        completion.telemetry.requested_reasoning_mode = options.reasoning_mode;
        completion.telemetry.provider_reasoning_parameters = provider_reasoning_parameters;
        completion.telemetry.reasoning_parameters_sent = reasoning_parameters_sent;
        Ok(completion)
    }

    fn complete_with_options(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
    ) -> Result<ModelCompletion, BoxErr> {
        #[cfg(feature = "otel")]
        let span = tracing::span!(
            tracing::Level::INFO,
            "model_complete",
            zorp.model = self.model.as_str(),
            zorp.messages_sent = messages.len(),
            zorp.tools_provided = tools.len(),
            zorp.requested_reasoning_mode = tracing::field::Empty,
            zorp.provider_reasoning_parameters = tracing::field::Empty,
            zorp.reasoning_parameters_sent = tracing::field::Empty,
            zorp.reasoning_content_available = tracing::field::Empty,
            zorp.actual_reasoning_tokens = tracing::field::Empty
        );
        #[cfg(feature = "otel")]
        let _guard = span.enter();

        let reasoning_mode = options.reasoning_mode;

        let (mut completion, provider_reasoning_parameters, reasoning_parameters_sent) = match self
            .provider
        {
            crate::provider::Provider::OpenAiCompatible => {
                let mut body = self.openai_body(messages, tools);
                let provider_reasoning_parameters =
                    crate::reasoning::apply_reasoning_mode(&mut body, &self.url, reasoning_mode);
                let reasoning_parameters_sent = provider_reasoning_parameters.is_some();
                #[cfg(feature = "otel")]
                record_reasoning_request_fields(
                    &span,
                    reasoning_mode,
                    &provider_reasoning_parameters,
                    reasoning_parameters_sent,
                );
                let auth = self.api_key.as_ref().map(|k| format!("Bearer {k}"));
                let mut headers: Vec<(&str, &str)> = Vec::new();
                if let Some(a) = &auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let resp = zorp::zorp_raw(&self.url, &headers, body)?;
                (
                    parse_assistant_completion(&resp)?,
                    provider_reasoning_parameters,
                    reasoning_parameters_sent,
                )
            }
            crate::provider::Provider::Anthropic => {
                let max_tokens = anthropic_max_tokens(self.max_tokens, reasoning_mode);
                let mut body =
                    crate::provider::messages_to_anthropic_body(&self.model, messages, max_tokens);
                if !tools.is_empty() {
                    body["tools"] = Value::Array(crate::provider::tools_to_anthropic(tools));
                }
                let provider_reasoning_parameters =
                    crate::reasoning::apply_anthropic_thinking(&mut body, reasoning_mode);
                let reasoning_parameters_sent = provider_reasoning_parameters.is_some();
                #[cfg(feature = "otel")]
                record_reasoning_request_fields(
                    &span,
                    reasoning_mode,
                    &provider_reasoning_parameters,
                    reasoning_parameters_sent,
                );
                let mut headers: Vec<(&str, &str)> = vec![("anthropic-version", "2023-06-01")];
                if let Some(k) = self.api_key.as_deref() {
                    headers.push(("x-api-key", k));
                }
                let resp = zorp::zorp_raw(&self.url, &headers, body)?;
                (
                    crate::provider::parse_anthropic_completion(&resp)?,
                    provider_reasoning_parameters,
                    reasoning_parameters_sent,
                )
            }
        };
        completion.telemetry.requested_reasoning_mode = reasoning_mode;
        completion.telemetry.provider_reasoning_parameters = provider_reasoning_parameters;
        completion.telemetry.reasoning_parameters_sent = reasoning_parameters_sent;

        #[cfg(feature = "otel")]
        {
            span.record(
                "zorp.reasoning_content_available",
                completion.telemetry.reasoning_content_available,
            );
            if let Some(tokens) = completion.telemetry.actual_reasoning_tokens {
                span.record("zorp.actual_reasoning_tokens", tokens);
            }
            if let Some(reasoning) = &completion.message.reasoning_content {
                let redacted_reasoning = crate::sandbox::redact_secrets(reasoning);
                tracing::event!(tracing::Level::INFO, name = "model_thinking", content = %redacted_reasoning);
            }
            if !completion.message.content.is_empty() {
                let redacted_content = crate::sandbox::redact_secrets(&completion.message.content);
                tracing::event!(tracing::Level::INFO, name = "model_response", content = %redacted_content);
            }
        }

        Ok(completion)
    }
}

impl Model for ConfiguredHttpModel {
    fn clone_box(&self) -> Box<dyn Model> {
        Box::new(self.clone())
    }

    /// Delegated, because this only adds a reasoning default. Answering
    /// for itself would make the same endpoint record two different
    /// model names depending on how it was wrapped.
    fn identity(&self) -> Option<&str> {
        self.inner.identity()
    }

    fn complete(&self, messages: &[Message], tools: &[Value]) -> Result<AssistantMessage, BoxErr> {
        self.complete_with_options(
            messages,
            tools,
            &crate::reasoning::CompletionOptions::default(),
        )
        .map(|completion| completion.message)
    }

    fn complete_with_options(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
    ) -> Result<ModelCompletion, BoxErr> {
        let options = crate::reasoning::CompletionOptions {
            reasoning_mode: effective_reasoning_mode(self.default_reasoning_mode, options),
        };
        self.inner.complete_with_options(messages, tools, &options)
    }

    /// Delegated explicitly. Without this the inherited default would call
    /// `complete_with_options` and buffer, so every caller that goes through
    /// a configured model, which is all of `zorp-web`, would stream nothing
    /// while the streaming code sat there looking correct.
    fn complete_streaming(
        &self,
        messages: &[Message],
        tools: &[Value],
        options: &crate::reasoning::CompletionOptions,
        cancel: Option<&crate::sandbox::CancelToken>,
        on_wait: &mut dyn FnMut(&str),
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ModelCompletion, BoxErr> {
        let options = crate::reasoning::CompletionOptions {
            reasoning_mode: effective_reasoning_mode(self.default_reasoning_mode, options),
        };
        self.inner
            .complete_streaming(messages, tools, &options, cancel, on_wait, on_delta)
    }

    fn session_reasoning_mode(&self) -> Option<crate::reasoning::ReasoningMode> {
        self.session_reasoning_mode()
    }

    fn set_session_reasoning_mode(
        &mut self,
        mode: Option<crate::reasoning::ReasoningMode>,
    ) -> Result<(), BoxErr> {
        self.set_session_reasoning_mode(mode);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn named(model: &str) -> HttpModel {
        HttpModel {
            url: "http://localhost/v1/chat/completions".into(),
            api_key: None,
            model: model.into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
    }

    /// aryabhatta records this as a condition, so a blank name would
    /// group every unnamed endpoint's runs together as though they
    /// shared a model. Removing the emptiness filter makes the second
    /// half of this fail.
    #[test]
    fn a_model_identity_is_a_name_or_nothing() {
        assert_eq!(named("claude-opus-5").identity(), Some("claude-opus-5"));

        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                named(blank).identity(),
                None,
                "{blank:?} is not a model name"
            );
        }
    }

    /// The reasoning wrapper only adds a default, so it must not answer
    /// for itself. Two runs against one endpoint recording two
    /// different model names would be invented confounding, which is
    /// exactly what the search layer hunts for.
    #[test]
    fn the_configured_wrapper_reports_the_model_it_wraps() {
        let wrapped = ConfiguredHttpModel {
            inner: named("claude-opus-5"),
            default_reasoning_mode: None,
        };

        assert_eq!(wrapped.identity(), named("claude-opus-5").identity());
    }

    /// A test double names nothing, so nothing is recorded for it.
    #[test]
    fn a_model_that_names_nothing_reports_none() {
        struct Anonymous;
        impl Model for Anonymous {
            fn complete(&self, _: &[Message], _: &[Value]) -> Result<AssistantMessage, BoxErr> {
                unreachable!("identity only")
            }
            fn clone_box(&self) -> Box<dyn Model> {
                Box::new(Anonymous)
            }
        }

        assert_eq!(Anonymous.identity(), None);
    }

    struct EnvGuard(Vec<(String, Option<String>)>);

    impl EnvGuard {
        fn set(values: &[(&str, Option<&str>)]) -> Self {
            let previous = values
                .iter()
                .map(|(name, _)| ((*name).to_string(), std::env::var(name).ok()))
                .collect();
            for (name, value) in values {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
            Self(previous)
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (name, value) in self.0.drain(..) {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }

    #[derive(Clone)]
    struct LegacyModel;

    impl Model for LegacyModel {
        fn complete(
            &self,
            _messages: &[Message],
            _tools: &[Value],
        ) -> Result<AssistantMessage, BoxErr> {
            Ok(AssistantMessage {
                content: "legacy".into(),
                tool_calls: Vec::new(),
                finish_reason: "stop".into(),
                reasoning_content: None,
            })
        }

        fn clone_box(&self) -> Box<dyn Model> {
            Box::new(self.clone())
        }
    }

    #[test]
    fn completion_options_default_to_legacy_complete_implementation() {
        let result = LegacyModel
            .complete_with_options(
                &[Message::user("hello")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
            )
            .unwrap();
        assert_eq!(result.message.content, "legacy");
    }

    #[test]
    fn legacy_completion_fallback_preserves_reasoning_telemetry() {
        #[derive(Clone)]
        struct ReasoningLegacyModel;

        impl Model for ReasoningLegacyModel {
            fn complete(
                &self,
                _messages: &[Message],
                _tools: &[Value],
            ) -> Result<AssistantMessage, BoxErr> {
                Ok(AssistantMessage {
                    content: "legacy".into(),
                    tool_calls: Vec::new(),
                    finish_reason: "stop".into(),
                    reasoning_content: Some("legacy trace".into()),
                })
            }

            fn clone_box(&self) -> Box<dyn Model> {
                Box::new(self.clone())
            }
        }

        let result = ReasoningLegacyModel
            .complete_with_options(
                &[Message::user("hello")],
                &[],
                &crate::reasoning::CompletionOptions {
                    reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
                },
            )
            .unwrap();

        assert_eq!(
            result.telemetry.requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
        assert!(result.telemetry.reasoning_content_available);
    }

    #[test]
    fn try_from_env_applies_reasoning_mode() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::set(&[
            ("ZORP_BASE_URL", Some("http://localhost:1234/v1")),
            ("ZORP_MODEL", Some("reasoning-model")),
            ("ZORP_REASONING_MODE", Some("high")),
        ]);

        let model = HttpModel::try_from_env().unwrap();

        assert_eq!(
            model.default_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn try_from_env_rejects_invalid_reasoning_mode() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::set(&[("ZORP_REASONING_MODE", Some("turbo"))]);

        let error = HttpModel::try_from_env().err().unwrap();

        assert!(error.to_string().contains("unknown reasoning mode: turbo"));
    }

    #[test]
    fn configured_model_applies_default_reasoning_mode() {
        let _lock = ENV_LOCK.lock().unwrap();
        let _env = EnvGuard::set(&[
            ("ZORP_BASE_URL", Some("http://localhost:1234/v1")),
            ("ZORP_MODEL", Some("reasoning-model")),
        ]);

        let model = HttpModel::from_env()
            .with_default_reasoning_mode(Some(crate::reasoning::ReasoningMode::High));

        assert_eq!(
            model.default_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn configured_model_session_reasoning_mode_is_mutable() {
        let mut model = HttpModel {
            url: "http://example.test/v1/chat/completions".into(),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
        .with_default_reasoning_mode(Some(crate::reasoning::ReasoningMode::Low));

        assert_eq!(
            model.session_reasoning_mode(),
            Some(crate::reasoning::ReasoningMode::Low)
        );

        model.set_session_reasoning_mode(Some(crate::reasoning::ReasoningMode::High));

        assert_eq!(
            model.session_reasoning_mode(),
            Some(crate::reasoning::ReasoningMode::High)
        );
    }

    #[test]
    fn completion_options_override_model_default() {
        let options = crate::reasoning::CompletionOptions {
            reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
        };
        let effective =
            effective_reasoning_mode(Some(crate::reasoning::ReasoningMode::Low), &options);
        assert_eq!(effective, Some(crate::reasoning::ReasoningMode::High));
    }

    #[test]
    fn completion_options_fall_back_to_model_default() {
        let options = crate::reasoning::CompletionOptions::default();
        let effective =
            effective_reasoning_mode(Some(crate::reasoning::ReasoningMode::Medium), &options);
        assert_eq!(effective, Some(crate::reasoning::ReasoningMode::Medium));
    }

    #[test]
    fn completion_options_can_change_reasoning_mode_across_calls() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = std::sync::mpsc::channel::<Value>();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                let header_end = loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0, "request ended before headers");
                    request.extend_from_slice(&buffer[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                while request.len() < header_end + content_length {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0, "request ended before body");
                    request.extend_from_slice(&buffer[..read]);
                }
                request_tx
                    .send(serde_json::from_slice(&request[header_end..]).unwrap())
                    .unwrap();

                let body = r#"{"choices":[{"message":{"content":"ok","reasoning_content":"thinking"},"finish_reason":"stop"}]}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });

        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
        .with_default_reasoning_mode(Some(crate::reasoning::ReasoningMode::Low));
        let transcript = [Message::user("same transcript")];
        let low = model
            .complete_with_options(
                &transcript,
                &[],
                &crate::reasoning::CompletionOptions::default(),
            )
            .unwrap();
        let high = model
            .complete_with_options(
                &transcript,
                &[],
                &crate::reasoning::CompletionOptions {
                    reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
                },
            )
            .unwrap();

        assert_eq!(
            low.telemetry.requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::Low)
        );
        assert_eq!(
            high.telemetry.requested_reasoning_mode,
            Some(crate::reasoning::ReasoningMode::High)
        );
        assert!(low.telemetry.reasoning_parameters_sent);
        assert!(high.telemetry.reasoning_parameters_sent);
        assert!(low.telemetry.reasoning_content_available);
        assert!(high.telemetry.reasoning_content_available);
        let low_request = request_rx.recv().unwrap();
        assert_eq!(low_request["reasoning_effort"], "low");
        assert!(low_request.get("reasoning").is_none());
        let high_request = request_rx.recv().unwrap();
        assert_eq!(high_request["reasoning_effort"], "high");
        assert!(high_request.get("reasoning").is_none());
        server.join().unwrap();
    }

    #[test]
    fn anthropic_provider_completes_against_mock_with_tool_use_and_thinking() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = std::sync::mpsc::channel::<(Value, String)>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            let header_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before headers");
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_string();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before body");
                request.extend_from_slice(&buffer[..read]);
            }
            let body: Value = serde_json::from_slice(&request[header_end..]).unwrap();
            request_tx.send((body, headers)).unwrap();

            let resp_body = r#"{"content":[{"type":"thinking","thinking":"reasoning here"},{"type":"text","text":"done"},{"type":"tool_use","id":"toolu_1","name":"read_file","input":{"path":"a.rs"}}],"stop_reason":"tool_use","usage":{"output_tokens":50}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            )
            .unwrap();
        });

        let model = HttpModel {
            url: format!("http://{address}/v1/messages"),
            api_key: Some("test-key".into()),
            model: "claude-x".into(),
            provider: crate::provider::Provider::Anthropic,
            max_tokens: Some(1234),
        };
        let completion = model
            .complete_with_options(
                &[Message::user("read a.rs")],
                &[json!({
                    "type": "function",
                    "function": {"name": "read_file", "description": "read", "parameters": {"type": "object"}}
                })],
                &crate::reasoning::CompletionOptions {
                    reasoning_mode: Some(crate::reasoning::ReasoningMode::High),
                },
            )
            .unwrap();
        server.join().unwrap();
        let (sent_body, sent_headers) = request_rx.recv().unwrap();

        assert_eq!(sent_body["model"], "claude-x");
        // Anthropic requires max_tokens > thinking.budget_tokens: the small
        // configured max_tokens (1234) must be raised above the 24000 budget.
        let sent_max_tokens = sent_body["max_tokens"].as_u64().unwrap();
        let sent_budget = sent_body["thinking"]["budget_tokens"].as_u64().unwrap();
        assert!(sent_max_tokens > sent_budget);
        assert_eq!(sent_max_tokens, 24000 + 1024);
        assert_eq!(
            sent_body["thinking"],
            json!({"type": "enabled", "budget_tokens": 24000})
        );
        assert_eq!(sent_body["tools"][0]["name"], "read_file");
        // Header casing on the wire is a ureq implementation detail, so compare
        // lowercased to avoid coupling the test to it.
        let sent_headers_lower = sent_headers.to_ascii_lowercase();
        assert!(sent_headers_lower.contains("x-api-key: test-key"));
        assert!(sent_headers_lower.contains("anthropic-version: 2023-06-01"));
        assert!(!sent_headers_lower.contains("authorization:"));

        assert_eq!(completion.message.content, "done");
        assert_eq!(completion.message.finish_reason, "tool_use");
        assert_eq!(completion.message.tool_calls[0].name, "read_file");
        assert_eq!(
            completion.message.reasoning_content.as_deref(),
            Some("reasoning here")
        );
        assert!(completion.telemetry.reasoning_parameters_sent);
        assert_eq!(completion.telemetry.actual_reasoning_tokens, Some(50));
    }

    #[test]
    fn anthropic_provider_defaults_max_tokens_when_unset() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = std::sync::mpsc::channel::<Value>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            let header_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            request_tx
                .send(serde_json::from_slice(&request[header_end..]).unwrap())
                .unwrap();

            let resp_body = r#"{"content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            )
            .unwrap();
        });

        let model = HttpModel {
            url: format!("http://{address}/v1/messages"),
            api_key: None,
            model: "claude-x".into(),
            provider: crate::provider::Provider::Anthropic,
            max_tokens: None,
        };
        model
            .complete_with_options(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
            )
            .unwrap();
        server.join().unwrap();
        let sent_body = request_rx.recv().unwrap();

        assert_eq!(
            sent_body["max_tokens"],
            crate::provider::DEFAULT_ANTHROPIC_MAX_TOKENS
        );
    }

    #[test]
    fn parses_plain_content() {
        let r = json!({"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}]});
        let m = parse_assistant(&r).unwrap();
        assert_eq!(m.content, "hello");
        assert_eq!(m.finish_reason, "stop");
        assert!(m.tool_calls.is_empty());
    }

    #[test]
    fn parses_native_tool_call_with_string_arguments() {
        let r = json!({"choices":[{"message":{"content":null,"tool_calls":[
            {"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":\"a.rs\"}"}}
        ]},"finish_reason":"tool_calls"}]});
        let m = parse_assistant(&r).unwrap();
        assert_eq!(m.content, "");
        assert_eq!(m.tool_calls.len(), 1);
        assert_eq!(m.tool_calls[0].id, "call_1");
        assert_eq!(m.tool_calls[0].name, "read_file");
        assert_eq!(m.tool_calls[0].arguments, json!({"path":"a.rs"}));
    }

    #[test]
    fn errors_on_missing_choices() {
        assert!(parse_assistant(&json!({"error":"x"})).is_err());
    }

    #[test]
    fn malformed_tool_call_arguments_keep_raw_string_and_error() {
        let r = json!({"choices":[{"message":{"content":null,"tool_calls":[
            {"id":"call_1","function":{"name":"read_file","arguments":"{not json"}}
        ]},"finish_reason":"tool_calls"}]});
        let m = parse_assistant(&r).unwrap();
        let (error, raw) = m.tool_calls[0].malformed_arguments().unwrap();
        assert_eq!(raw, "{not json");
        assert!(!error.is_empty());
    }

    #[test]
    fn well_formed_arguments_are_not_marked_malformed() {
        let r = json!({"choices":[{"message":{"content":null,"tool_calls":[
            {"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":\"a.rs\"}"}}
        ]},"finish_reason":"tool_calls"}]});
        let m = parse_assistant(&r).unwrap();
        assert!(m.tool_calls[0].malformed_arguments().is_none());
    }

    #[test]
    fn anthropic_max_tokens_raised_above_thinking_budget() {
        use crate::reasoning::ReasoningMode;
        // Small configured value is raised above the budget plus headroom.
        assert_eq!(
            anthropic_max_tokens(Some(1234), Some(ReasoningMode::High)),
            24000 + 1024
        );
        // No reasoning: the configured or default value is untouched.
        assert_eq!(anthropic_max_tokens(Some(1234), None), 1234);
        assert_eq!(
            anthropic_max_tokens(None, None),
            crate::provider::DEFAULT_ANTHROPIC_MAX_TOKENS
        );
        // Already-large values win over the clamp.
        assert_eq!(
            anthropic_max_tokens(Some(50_000), Some(ReasoningMode::High)),
            50_000
        );
        // A small budget below the default leaves the default alone.
        assert_eq!(
            anthropic_max_tokens(None, Some(ReasoningMode::Minimal)),
            crate::provider::DEFAULT_ANTHROPIC_MAX_TOKENS
        );
    }

    #[test]
    fn message_body_cache_matches_fresh_serialization() {
        let make = || {
            vec![
                Message::system("s"),
                Message::user_multimodal(vec![
                    ContentPart::Text("look".into()),
                    ContentPart::Image {
                        data: vec![1, 2, 3, 4],
                        mime_type: "image/png".into(),
                    },
                ]),
                Message::assistant_with_calls(
                    "",
                    vec![ToolCall {
                        id: "c1".into(),
                        name: "t".into(),
                        arguments: json!({"a": 1}),
                    }],
                ),
                Message::tool_result("c1", "result"),
            ]
        };
        let cached = make();
        let first = messages_to_body("m", &cached);
        // Every message is now cached, including its image encoding.
        assert!(cached.iter().all(|m| m.body_cache.openai.get().is_some()));
        assert!(cached[1].body_cache.images.get().is_some());
        // A second pass over the cache and a fresh, cache-free serialization
        // both produce byte-identical bodies.
        assert_eq!(first, messages_to_body("m", &cached));
        assert_eq!(first, messages_to_body("m", &make()));
    }

    /// The web app pins a model per conversation and a turn may change it. The
    /// notes are added per request, so the request after a switch carries the
    /// new model's notes and the transcript itself never changes.
    #[test]
    fn the_request_after_a_model_switch_carries_the_new_models_notes() {
        let messages = [
            Message::system(crate::identity::DEFAULT_SYSTEM_PROMPT),
            Message::user("u"),
        ];
        let sent = |model: &str| {
            let m = HttpModel {
                url: String::new(),
                api_key: None,
                model: model.into(),
                provider: crate::provider::Provider::OpenAiCompatible,
                max_tokens: None,
            };
            m.openai_body(&messages, &[])["messages"][0]["content"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let qwen = crate::identity::model_notes("qwen4:latest").unwrap();
        let muse = crate::identity::model_notes("muse-glimmer-1.5:latest").unwrap();
        assert!(sent("qwen4:latest").ends_with(qwen));
        let after = sent("muse-glimmer-1.5:latest");
        assert!(after.ends_with(muse) && !after.contains(qwen));
        assert_eq!(sent("gpt-4o"), crate::identity::DEFAULT_SYSTEM_PROMPT);
        assert_eq!(messages[0].text(), crate::identity::DEFAULT_SYSTEM_PROMPT);
    }

    #[test]
    fn messages_to_body_shape() {
        let body = messages_to_body("m", &[Message::system("s"), Message::user("u")]);
        assert_eq!(body["model"], "m");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"], "u");
        assert!(body["messages"][0].get("tool_calls").is_none());
        assert!(body["messages"][1].get("tool_call_id").is_none());
    }

    #[test]
    fn injects_reasoning_payload_into_request_body() {
        let mut body = messages_to_body("m", &[Message::user("u")]);
        let payload = crate::reasoning::apply_reasoning_mode(
            &mut body,
            "https://api.openai.com/v1/chat/completions",
            Some(crate::reasoning::ReasoningMode::Low),
        )
        .unwrap();
        assert_eq!(payload, json!({"reasoning_effort": "low"}));
        assert_eq!(body["reasoning_effort"], "low");
        assert!(body.get("reasoning").is_none());
    }

    #[test]
    fn leaves_body_unchanged_when_reasoning_mode_is_absent() {
        let mut body = messages_to_body("m", &[Message::user("u")]);
        let payload = crate::reasoning::apply_reasoning_mode(
            &mut body,
            "https://api.openai.com/v1/chat/completions",
            None,
        );
        assert!(payload.is_none());
        assert!(body.get("reasoning").is_none());
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn does_not_report_parameters_sent_when_body_cannot_be_modified() {
        let mut body = Value::Null;
        let payload = crate::reasoning::apply_reasoning_mode(
            &mut body,
            "https://api.openai.com/v1/chat/completions",
            Some(crate::reasoning::ReasoningMode::Low),
        );
        assert!(payload.is_none());
        assert_eq!(body, Value::Null);
    }

    #[test]
    fn parses_reasoning_tokens_from_usage_metadata() {
        let resp = json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
            "usage": {"completion_tokens_details": {"reasoning_tokens": 42}}
        });
        assert_eq!(crate::reasoning::parse_reasoning_tokens(&resp), Some(42));
    }

    #[test]
    fn parses_reasoning_tokens_from_output_token_details() {
        let resp = json!({
            "usage": {"output_tokens_details": {"reasoning_tokens": 24}}
        });
        assert_eq!(crate::reasoning::parse_reasoning_tokens(&resp), Some(24));
    }

    #[test]
    fn parses_reasoning_tokens_from_provider_usage_field() {
        let resp = json!({"usage": {"reasoning_tokens": 12}});
        assert_eq!(crate::reasoning::parse_reasoning_tokens(&resp), Some(12));
    }

    #[test]
    fn assistant_tool_call_serializes_native_shape() {
        let call = ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: json!({"path":"a.rs"}),
        };
        let body = messages_to_body("m", &[Message::assistant_with_calls("", vec![call])]);
        let tc = &body["messages"][0]["tool_calls"][0];
        assert_eq!(tc["id"], "c1");
        assert_eq!(tc["type"], "function");
        assert_eq!(tc["function"]["name"], "read_file");
        assert_eq!(tc["function"]["arguments"], "{\"path\":\"a.rs\"}");
    }

    #[test]
    fn tool_result_serializes_with_id() {
        let body = messages_to_body("m", &[Message::tool_result("c1", "file contents")]);
        assert_eq!(body["messages"][0]["role"], "tool");
        assert_eq!(body["messages"][0]["tool_call_id"], "c1");
        assert_eq!(body["messages"][0]["content"], "file contents");
    }

    #[test]
    fn parses_reasoning_content_field() {
        let r = json!({"choices":[{"message":{"content":"hello", "reasoning_content":"thinking 123"},"finish_reason":"stop"}]});
        let m = parse_assistant(&r).unwrap();
        assert_eq!(m.content, "hello");
        assert_eq!(m.reasoning_content, Some("thinking 123".to_string()));
    }

    #[test]
    fn parses_think_tags_in_content() {
        let r = json!({"choices":[{"message":{"content":"<think>\nthinking 456\n</think>\nhello"},"finish_reason":"stop"}]});
        let m = parse_assistant(&r).unwrap();
        assert_eq!(m.content, "hello");
        assert_eq!(m.reasoning_content, Some("thinking 456".to_string()));
    }

    #[test]
    fn blank_reasoning_traces_are_not_available() {
        for response in [
            json!({"choices":[{"message":{"content":"hello", "reasoning_content":"  \n "},"finish_reason":"stop"}]}),
            json!({"choices":[{"message":{"content":"hello", "thinking":"\t"},"finish_reason":"stop"}]}),
            json!({"choices":[{"message":{"content":"<think> \n </think>hello"},"finish_reason":"stop"}]}),
        ] {
            let completion = parse_assistant_completion(&response).unwrap();
            assert_eq!(completion.message.reasoning_content, None);
            assert!(!completion.telemetry.reasoning_content_available);
        }
    }

    #[test]
    fn serializes_reasoning_content_with_think_tags() {
        let mut m = Message::assistant("hello");
        m.reasoning_content = Some("thinking 123".to_string());
        let body = messages_to_body("m", &[m]);
        assert_eq!(
            body["messages"][0]["content"],
            "<think>\nthinking 123\n</think>\nhello"
        );
    }

    #[test]
    fn parses_think_tags_missing_closing_tag() {
        let r = json!({"choices":[{"message":{"content":"<think>\nthinking 789\n"},"finish_reason":"length"}]});
        let m = parse_assistant(&r).unwrap();
        assert_eq!(m.content, "");
        assert_eq!(m.reasoning_content, Some("thinking 789".to_string()));
    }

    #[test]
    fn text_helper_concatenates_text_parts() {
        let m = Message {
            role: "user".into(),
            content: vec![
                ContentPart::Text("hello ".into()),
                ContentPart::Text("world".into()),
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        };
        assert_eq!(m.text(), "hello world");
    }

    #[test]
    fn text_helper_skips_image_parts() {
        let m = Message {
            role: "user".into(),
            content: vec![
                ContentPart::Text("describe this: ".into()),
                ContentPart::Image {
                    data: vec![0x89, 0x50],
                    mime_type: "image/png".into(),
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        };
        assert_eq!(m.text(), "describe this: ");
        assert!(m.has_images());
    }

    #[test]
    fn an_attached_file_is_told_to_the_model_and_is_not_the_persons_words() {
        let file = ContentPart::File {
            path: "scratch/attachments/a.pdf".into(),
        };
        let line = "[Attached file, saved in the workspace at scratch/attachments/a.pdf]";
        let m = Message::user_multimodal(vec![ContentPart::Text("read".into()), file.clone()]);
        assert_eq!(m.text(), "read");
        // No image, so the content stays the plain string every provider takes.
        assert_eq!(
            super::message_to_json(&m)["content"],
            format!("read\n\n{line}")
        );

        let m = Message::user_multimodal(vec![
            ContentPart::Text("look".into()),
            file,
            ContentPart::Image {
                data: vec![1],
                mime_type: "image/png".into(),
            },
        ]);
        let json = super::message_to_json(&m);
        assert_eq!(json["content"][1]["text"], line);
        assert_eq!(json["content"][2]["type"], "image_url");
    }

    #[test]
    fn text_only_message_has_no_images() {
        let m = Message::user("hello");
        assert!(!m.has_images());
        assert_eq!(m.text(), "hello");
    }

    #[test]
    fn user_multimodal_constructor() {
        let parts = vec![
            ContentPart::Text("what is this?".into()),
            ContentPart::Image {
                data: vec![1, 2, 3],
                mime_type: "image/jpeg".into(),
            },
        ];
        let m = Message::user_multimodal(parts);
        assert_eq!(m.role, "user");
        assert!(m.has_images());
        assert_eq!(m.text(), "what is this?");
    }

    #[test]
    fn message_to_json_serializes_images_as_content_array() {
        let m = Message {
            role: "user".into(),
            content: vec![
                ContentPart::Text("describe this".into()),
                ContentPart::Image {
                    data: vec![0x89, 0x50, 0x4E, 0x47],
                    mime_type: "image/png".into(),
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            body_cache: BodyCache::default(),
        };
        let json = super::message_to_json(&m);
        let content = json["content"].as_array().expect("should be array");
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "describe this");
        assert_eq!(content[1]["type"], "image_url");
        let url = content[1]["image_url"]["url"].as_str().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn message_to_json_text_only_stays_string() {
        let m = Message::user("hello");
        let json = super::message_to_json(&m);
        assert!(json["content"].is_string());
        assert_eq!(json["content"], "hello");
    }

    /// Serve one SSE response, written in several pieces so the decoder is
    /// exercised on real chunk boundaries rather than one tidy buffer.
    /// Returns the address and a channel carrying the request body.
    fn sse_stub(events: Vec<String>) -> (std::net::SocketAddr, std::sync::mpsc::Receiver<Value>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = std::sync::mpsc::channel::<Value>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            let header_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before headers");
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_string();
            let content_length = headers
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before body");
                request.extend_from_slice(&buffer[..read]);
            }
            request_tx
                .send(serde_json::from_slice(&request[header_end..]).unwrap())
                .unwrap();

            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            for event in events {
                write!(stream, "data: {event}\n\n").unwrap();
                stream.flush().unwrap();
            }
            write!(stream, "data: [DONE]\n\n").unwrap();
            stream.flush().unwrap();
        });
        (address, request_rx)
    }

    fn hello_stream() -> Vec<String> {
        vec![
            json!({"choices":[{"delta":{"content":"he"}}]}).to_string(),
            json!({"choices":[{"delta":{"content":"llo"}}]}).to_string(),
            json!({"choices":[{"delta":{},"finish_reason":"stop"}]}).to_string(),
        ]
    }

    #[test]
    fn an_openai_compatible_completion_streams_its_text_in_pieces() {
        let (address, requests) = sse_stub(hello_stream());
        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        };
        let mut deltas = Vec::new();
        let completion = model
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |chunk| deltas.push(chunk.to_string()),
            )
            .unwrap();

        assert_eq!(
            deltas,
            vec!["he".to_string(), "llo".to_string()],
            "the answer did not arrive in pieces, so nothing streamed"
        );
        assert_eq!(completion.message.content, "hello");
        assert_eq!(completion.message.finish_reason, "stop");

        let body = requests.recv().unwrap();
        assert_eq!(
            body["stream"],
            json!(true),
            "the request never asked the provider to stream"
        );
        assert!(
            body.get("max_tokens").is_none(),
            "no cap was configured, so none may be sent: {body}"
        );
    }

    /// A reasoning model on a local server spent the server's default output
    /// cap on thinking. A cap the person configured has to reach that server.
    #[test]
    fn an_openai_compatible_request_carries_a_configured_max_tokens() {
        let (address, requests) = sse_stub(hello_stream());
        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: Some(65536),
        };
        model
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |_| {},
            )
            .unwrap();

        assert_eq!(requests.recv().unwrap()["max_tokens"], json!(65536));
        // The fixed caps internal calls set are for Anthropic only.
        use crate::provider::Provider;
        assert_eq!(Provider::OpenAiCompatible.anthropic_cap(64), None);
        assert_eq!(Provider::Anthropic.anthropic_cap(64), Some(64));
    }

    /// The trap. `zorp-web` builds a `ConfiguredHttpModel`, so a streaming
    /// implementation that only covers `HttpModel` looks complete, compiles,
    /// passes its own tests, and streams nothing in the product.
    #[test]
    fn a_configured_model_streams_rather_than_silently_buffering() {
        let (address, _requests) = sse_stub(hello_stream());
        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
        .with_default_reasoning_mode(None);

        let mut deltas = Vec::new();
        let completion = model
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |chunk| deltas.push(chunk.to_string()),
            )
            .unwrap();

        assert!(
            deltas.len() > 1,
            "ConfiguredHttpModel delivered the answer in one lump: {deltas:?}"
        );
        assert_eq!(completion.message.content, "hello");
    }

    /// Reasoning must not reach a caller that is putting deltas on a page.
    #[test]
    fn streamed_think_tags_never_reach_the_delta_callback() {
        let (address, _requests) = sse_stub(vec![
            json!({"choices":[{"delta":{"content":"<thi"}}]}).to_string(),
            json!({"choices":[{"delta":{"content":"nk>plotting</think>"}}]}).to_string(),
            json!({"choices":[{"delta":{"content":"answer"}}]}).to_string(),
            json!({"choices":[{"delta":{},"finish_reason":"stop"}]}).to_string(),
        ]);
        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        };
        let mut deltas = Vec::new();
        let completion = model
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |chunk| deltas.push(chunk.to_string()),
            )
            .unwrap();

        assert_eq!(deltas.concat(), "answer", "reasoning leaked to the page");
        assert_eq!(completion.message.content, "answer");
        assert_eq!(
            completion.message.reasoning_content.as_deref(),
            Some("plotting")
        );
    }

    /// A model with no streaming support must still satisfy a caller that
    /// asked for deltas, or every test double and the Anthropic path break.
    #[test]
    fn a_model_that_cannot_stream_still_reports_its_answer_once() {
        struct Buffered;
        impl Model for Buffered {
            fn clone_box(&self) -> Box<dyn Model> {
                Box::new(Buffered)
            }
            fn complete(&self, _: &[Message], _: &[Value]) -> Result<AssistantMessage, BoxErr> {
                Ok(AssistantMessage {
                    content: "all at once".into(),
                    tool_calls: vec![],
                    finish_reason: "stop".into(),
                    reasoning_content: None,
                })
            }
        }
        let mut deltas = Vec::new();
        let completion = Buffered
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |chunk| deltas.push(chunk.to_string()),
            )
            .unwrap();
        assert_eq!(deltas, vec!["all at once".to_string()]);
        assert_eq!(completion.message.content, "all at once");
    }

    /// A provider that ignores `stream` and answers with a whole JSON body.
    /// Proxies, gateways, mocks and older local runtimes all do this. Before
    /// this was handled, they answered nothing at all: no error, no text, just
    /// an empty turn, which is the worst failure shape available here.
    #[test]
    fn a_provider_that_ignores_the_stream_flag_still_produces_its_answer() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Read exactly the headers and then exactly the declared body.
            // Anything looser here is a flaky test rather than a fast one.
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            let header_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before headers");
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let content_length = String::from_utf8_lossy(&request[..header_end])
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            while request.len() < header_end + content_length {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "request ended before body");
                request.extend_from_slice(&buffer[..read]);
            }
            let body =
                r#"{"choices":[{"message":{"content":"buffered anyway"},"finish_reason":"stop"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        });

        let model = HttpModel {
            url: format!("http://{address}/v1/chat/completions"),
            api_key: None,
            model: "test-model".into(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        };
        let mut deltas = Vec::new();
        let completion = model
            .complete_streaming(
                &[Message::user("hi")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |chunk| deltas.push(chunk.to_string()),
            )
            .unwrap();

        assert_eq!(completion.message.content, "buffered anyway");
        assert_eq!(
            deltas,
            vec!["buffered anyway".to_string()],
            "a non-streaming provider reported no text at all"
        );
    }

    /// A provider that streams reasoning and never acts, the way Qwen 4's
    /// runaway first turns did. Returns its address and how many events it
    /// managed to write before the client went away.
    fn endless_reasoning() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        endless_reasoning_of("x".repeat(1000))
    }

    /// The same provider, streaming `piece` over and over.
    fn endless_reasoning_of(
        piece: String,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let written = std::sync::Arc::new(AtomicUsize::new(0));
        let count = written.clone();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            // Headers, then the body by its length.
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buf).unwrap();
                seen.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&seen).to_lowercase();
            let head = text.find("\r\n\r\n").unwrap() + 4;
            let length: usize = text
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map_or(0, |v| v.trim().parse().unwrap());
            let mut have = seen.len() - head;
            while have < length {
                have += socket.read(&mut buf).unwrap();
            }
            let _ = socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            );
            for _ in 0..1000 {
                let event = format!(
                    "data: {}\n\n",
                    json!({"choices": [{"delta": {"reasoning_content": piece}}]})
                );
                if socket.write_all(event.as_bytes()).is_err() {
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        (format!("http://{address}/v1/chat/completions"), written)
    }

    fn streaming_model(url: String, model: &str) -> HttpModel {
        HttpModel {
            url,
            api_key: None,
            model: model.to_string(),
            provider: crate::provider::Provider::OpenAiCompatible,
            max_tokens: None,
        }
    }

    #[test]
    fn qwen4_reasoning_past_its_cap_is_cut_off_and_marked() {
        let (url, written) = endless_reasoning();
        let model = streaming_model(url, "qwen4:latest");
        let completion = model
            .complete_streaming(
                &[Message::user("go")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            completion.message.finish_reason,
            crate::streaming::REASONING_CAP
        );
        assert!(completion.message.content.is_empty());
        assert!(completion.message.tool_calls.is_empty());
        // Stopped near the cap, nowhere near the 1,000,000 characters on offer.
        let cap = crate::identity::reasoning_cap("qwen4:latest").unwrap();
        let reasoning = completion.message.reasoning_content.unwrap_or_default();
        assert!(
            reasoning.len() > cap && reasoning.len() < cap + 8_000,
            "{}",
            reasoning.len()
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            written.load(std::sync::atomic::Ordering::SeqCst) < 200,
            "the provider kept writing after the cap: the connection was not dropped"
        );
    }

    #[test]
    fn reasoning_that_loops_is_cut_off_for_a_model_without_a_cap() {
        let (url, written) = endless_reasoning_of(
            "Let me check the disassembly at that offset with objdump.\n".into(),
        );
        let model = streaming_model(url, "muse:latest");
        assert_eq!(crate::identity::reasoning_cap("muse:latest"), None);
        let completion = model
            .complete_streaming(
                &[Message::user("go")],
                &[],
                &crate::reasoning::CompletionOptions::default(),
                None,
                &mut |_| {},
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            completion.message.finish_reason,
            crate::streaming::REASONING_LOOP
        );
        assert!(completion.message.tool_calls.is_empty());
        let reasoning = completion.message.reasoning_content.unwrap_or_default();
        assert!(reasoning.len() < 2_000, "{}", reasoning.len());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(written.load(std::sync::atomic::Ordering::SeqCst) < 200);
    }

    #[test]
    fn a_caller_cancel_ends_a_quiet_read_without_waiting_for_a_payload() {
        // A provider that accepts and then says nothing. The cancel must
        // still be seen: zorp's helper copies it to the token the read uses.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        std::thread::spawn(move || {
            use std::io::Write;
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: hi\n\n",
            );
            for _ in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if socket.write_all(b": still here\n\n").is_err() {
                    return;
                }
            }
        });
        let cancel: crate::sandbox::CancelToken =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let raise = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            raise.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        let result = streaming_model(url, "muse:latest").complete_streaming(
            &[Message::user("go")],
            &[],
            &crate::reasoning::CompletionOptions::default(),
            Some(&cancel),
            &mut |_| {},
            &mut |_| {},
        );
        assert!(result.is_err(), "a cancelled read must not return a reply");
        assert!(started.elapsed() < std::time::Duration::from_millis(1500));
    }

    #[test]
    fn a_caller_cancel_still_cancels_a_model_with_a_cap() {
        // Raised well before the cap could be reached (64 events at 1 ms
        // each), so a capped reply here would mean the cancel was lost.
        let cancel: crate::sandbox::CancelToken =
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (url, _) = endless_reasoning();
        let model = streaming_model(url, "qwen4:latest");
        let raised = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            raised.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let result = model.complete_streaming(
            &[Message::user("go")],
            &[],
            &crate::reasoning::CompletionOptions::default(),
            Some(&cancel),
            &mut |_| {},
            &mut |_| {},
        );
        assert!(
            result.is_err(),
            "a raised cancel came back as a capped reply"
        );
    }
}
