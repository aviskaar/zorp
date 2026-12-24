use crate::event::{Event, EventKind};
use std::sync::mpsc::Sender;
use zorp_agent::Renderer;

/// Bridges the agent's activity callbacks onto a channel the SSE endpoint
/// drains.
///
/// Sends are best effort. A browser that has gone away must not stall the
/// agent, so a closed receiver is ignored rather than propagated.
pub struct WebRenderer {
    tx: Sender<Event>,
    seq: u64,
    /// When set, sequence numbers come from here instead of the local
    /// counter, so the renderer and the approval gate share one ordering.
    shared: Option<std::sync::Arc<std::sync::Mutex<u64>>>,
}

impl WebRenderer {
    pub fn new(tx: Sender<Event>) -> Self {
        WebRenderer {
            tx,
            seq: 0,
            shared: None,
        }
    }

    /// Share a sequence counter with another emitter, such as the approval
    /// gate, so all events on one session are totally ordered.
    pub fn set_seq(&mut self, shared: std::sync::Arc<std::sync::Mutex<u64>>) {
        self.shared = Some(shared);
    }

    fn next_seq(&mut self) -> u64 {
        match &self.shared {
            Some(shared) => {
                let mut guard = shared.lock().unwrap();
                let seq = *guard;
                *guard += 1;
                seq
            }
            None => {
                let seq = self.seq;
                self.seq += 1;
                seq
            }
        }
    }

    pub fn emit(&mut self, kind: EventKind) {
        let seq = self.next_seq();
        let _ = self.tx.send(Event { seq, kind });
    }
}

impl Renderer for WebRenderer {
    fn working(&mut self) {
        self.emit(EventKind::Working);
    }

    fn working_done(&mut self) {
        self.emit(EventKind::WorkingDone);
    }

    fn tool(&mut self, name: &str, summary: &str) {
        self.tool_described(name, summary, None);
    }

    fn tool_starting(&mut self, name: &str, description: Option<&str>) {
        self.emit(EventKind::ToolStarted {
            name: name.to_string(),
            phrase: description.map(str::to_string),
        });
    }

    fn tool_described(&mut self, name: &str, summary: &str, description: Option<&str>) {
        self.emit(EventKind::Tool {
            name: name.to_string(),
            summary: summary.to_string(),
            phrase: description.map(str::to_string),
        });
    }

    fn verify(&mut self, command: &str, passed: bool) {
        self.emit(EventKind::Verify {
            command: command.to_string(),
            passed,
        });
    }

    fn notice(&mut self, text: &str) {
        self.emit(EventKind::Notice {
            text: text.to_string(),
        });
    }

    fn assistant_delta(&mut self, chunk: &str) {
        self.emit(EventKind::AssistantDelta {
            text: chunk.to_string(),
        });
    }

    fn assistant_withdrawn(&mut self, events: usize, reask: usize, bound: usize) {
        self.emit(EventKind::AssistantWithdrawn {
            events,
            reask,
            bound,
        });
    }

    fn steered(&mut self, text: &str) {
        self.emit(EventKind::Steered {
            text: text.to_string(),
        });
    }

    fn assistant(&mut self, text: &str) {
        self.emit(EventKind::Assistant {
            text: text.to_string(),
        });
    }

    fn context(&mut self, usage: &zorp_agent::ContextUsage) {
        self.emit(EventKind::Context {
            used_tokens: usage.used_tokens,
            limit_tokens: usage.limit_tokens,
            source: usage.source.as_str().to_string(),
        });
    }

    fn compacting(&mut self, messages: usize, tokens_before: u64, manual: bool) {
        self.emit(EventKind::Compacting {
            messages,
            tokens_before,
            manual,
        });
    }

    fn compacted(&mut self, result: &zorp_agent::CompactionOutcome) {
        self.emit(EventKind::Compacted {
            ok: result.ok,
            boundary_seq: result.boundary_seq,
            tokens_before: result.tokens_before,
            tokens_after: result.tokens_after,
            summary: result.summary.clone(),
            reason: result.reason.clone(),
            manual: result.manual,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_callbacks_become_events_in_order() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.tool("read_file", "a.txt (1 lines)");
        r.assistant("hello");
        drop(r);

        let events: Vec<Event> = rx.iter().collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].seq, 0);
        assert_eq!(events[1].seq, 1);
        assert!(matches!(&events[0].kind, EventKind::Tool { name, .. } if name == "read_file"));
        assert!(matches!(&events[1].kind, EventKind::Assistant { text } if text == "hello"));
    }

    /// The browser reconnects with Last-Event-ID, so seq must never repeat.
    #[test]
    fn seq_is_monotonic_across_kinds() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.working();
        r.notice("n");
        r.verify("cargo test", true);
        drop(r);
        let seqs: Vec<u64> = rx.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
    }

    #[test]
    fn deltas_become_their_own_event_kind_rather_than_assistant_messages() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.assistant_delta("he");
        r.assistant_delta("llo");
        r.assistant("hello");
        drop(r);

        let events: Vec<Event> = rx.iter().collect();
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match &e.kind {
                EventKind::AssistantDelta { .. } => "delta",
                EventKind::Assistant { .. } => "final",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["delta", "delta", "final"],
            "the browser cannot tell a preview from the answer"
        );
    }

    /// A withdrawal is its own frame, between the dead fragments and the
    /// fresh ones, so the browser can take the first lot down.
    #[test]
    fn a_withdrawal_is_its_own_frame_carrying_the_count_and_the_re_ask() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.assistant_delta("he");
        r.assistant_withdrawn(1618, 1, 2);
        r.assistant_delta("hello");
        drop(r);

        let json: Vec<String> = rx
            .iter()
            .map(|e| serde_json::to_string(&e).unwrap())
            .collect();
        assert_eq!(json.len(), 3);
        assert!(
            json[1].contains("\"type\":\"assistant_withdrawn\""),
            "{}",
            json[1]
        );
        assert!(json[1].contains("\"events\":1618"), "{}", json[1]);
        assert!(json[1].contains("\"reask\":1"), "{}", json[1]);
        assert!(json[1].contains("\"bound\":2"), "{}", json[1]);
    }

    /// The description the model gave its call reaches the browser as the
    /// tool event's `phrase`, and a call without one sends none.
    #[test]
    fn a_described_call_carries_its_phrase_and_a_plain_one_does_not() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.tool_described(
            "run_command(ls web/src)",
            "exited 0",
            Some("Listing files in web/src"),
        );
        r.tool_described("run_command(ls)", "exited 0", None);
        r.tool("read_file", "a.txt (1 lines)");
        drop(r);

        let events: Vec<Event> = rx.iter().collect();
        assert_eq!(events.len(), 3);
        assert!(matches!(
            &events[0].kind,
            EventKind::Tool { phrase: Some(p), .. } if p == "Listing files in web/src"
        ));
        assert!(matches!(
            &events[1].kind,
            EventKind::Tool { phrase: None, .. }
        ));
        assert!(matches!(
            &events[2].kind,
            EventKind::Tool { phrase: None, .. }
        ));
    }

    /// A call starting is its own frame, ahead of the result, with the
    /// same name and phrase the result will carry, so the browser can find
    /// the pending line to settle. No key at all for a missing phrase, the
    /// shape `tool` already uses.
    #[test]
    fn a_call_starting_is_a_tool_started_frame_ahead_of_its_result() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.tool_starting("run_command(ls web/src)", Some("Listing files in web/src"));
        r.tool_described(
            "run_command(ls web/src)",
            "exited 0",
            Some("Listing files in web/src"),
        );
        r.tool_starting("read_file", None);
        drop(r);

        let json: Vec<String> = rx
            .iter()
            .map(|e| serde_json::to_string(&e).unwrap())
            .collect();
        assert_eq!(json.len(), 3);
        assert_eq!(
            json[0],
            "{\"seq\":0,\"type\":\"tool_started\",\"name\":\"run_command(ls web/src)\",\
             \"phrase\":\"Listing files in web/src\"}"
        );
        assert!(json[1].contains("\"type\":\"tool\""), "{}", json[1]);
        assert_eq!(
            json[2],
            "{\"seq\":2,\"type\":\"tool_started\",\"name\":\"read_file\"}"
        );
    }

    /// A browser that closed its stream must not take the agent down with it.
    #[test]
    fn a_dropped_receiver_does_not_panic_the_renderer() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        drop(rx);
        r.assistant("nobody is listening");
    }

    /// The browser must be able to tell a measurement from a guess, so the
    /// source travels with the number rather than being inferred from it.
    #[test]
    fn context_usage_carries_where_its_number_came_from() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut r = WebRenderer::new(tx);
        r.context(&zorp_agent::ContextUsage {
            used_tokens: 1234,
            source: zorp_agent::UsageSource::Reported,
            limit_tokens: Some(8192),
        });
        r.context(&zorp_agent::ContextUsage {
            used_tokens: 99,
            source: zorp_agent::UsageSource::Estimated,
            limit_tokens: None,
        });
        drop(r);

        let events: Vec<Event> = rx.iter().collect();
        let json: Vec<String> = events
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        assert!(json[0].contains("\"type\":\"context\""), "{}", json[0]);
        assert!(json[0].contains("\"source\":\"reported\""), "{}", json[0]);
        assert!(json[0].contains("\"limit_tokens\":8192"), "{}", json[0]);
        assert!(json[1].contains("\"source\":\"estimated\""), "{}", json[1]);
        assert!(
            !json[1].contains("limit_tokens"),
            "an unknown window must not arrive as a number: {}",
            json[1]
        );
    }

    #[test]
    fn events_serialize_tagged_by_type() {
        let e = Event {
            seq: 7,
            kind: EventKind::Tool {
                name: "run_command".into(),
                summary: "exited 0".into(),
                phrase: None,
            },
        };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("\"type\":\"tool\""), "{json}");
        assert!(json.contains("\"seq\":7"), "{json}");
        assert!(json.contains("\"name\":\"run_command\""), "{json}");
    }
}
