use crossterm::style::Stylize;
use std::io::{self, IsTerminal, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const DEFAULT_SPINNER_VERBS: &[&str] = &[
    "Accomplishing",
    "Actioning",
    "Actualizing",
    "Architecting",
    "Baking",
    "Beaming",
    "Beboppin'",
    "Befuddling",
    "Billowing",
    "Blanching",
    "Bloviating",
    "Boogieing",
    "Boondoggling",
    "Booping",
    "Bootstrapping",
    "Brewing",
    "Burrowing",
    "Calculating",
    "Canoodling",
    "Caramelizing",
    "Cascading",
    "Catapulting",
    "Cerebrating",
    "Channeling",
    "Channelling",
    "Choreographing",
    "Churning",
    "Clauding",
    "Coalescing",
    "Cogitating",
    "Combobulating",
    "Composing",
    "Computing",
    "Concocting",
    "Considering",
    "Contemplating",
    "Cooking",
    "Crafting",
    "Creating",
    "Crunching",
    "Crystallizing",
    "Cultivating",
    "Deciphering",
    "Deliberating",
    "Determining",
    "Dilly-dallying",
    "Discombobulating",
    "Doing",
    "Doodling",
    "Drizzling",
    "Ebbing",
    "Effecting",
    "Elucidating",
    "Embellishing",
    "Enchanting",
    "Envisioning",
    "Evaporating",
    "Fermenting",
    "Fiddle-faddling",
    "Finagling",
    "Flambeing",
    "Flibbertigibbeting",
    "Flowing",
    "Flummoxing",
    "Fluttering",
    "Forging",
    "Forming",
    "Frolicking",
    "Frosting",
    "Gallivanting",
    "Galloping",
    "Garnishing",
    "Generating",
    "Germinating",
    "Gitifying",
    "Grooving",
    "Gusting",
    "Harmonizing",
    "Hashing",
    "Hatching",
    "Herding",
    "Honking",
    "Hullaballooing",
    "Hyperspacing",
    "Ideating",
    "Imagining",
    "Improvising",
    "Incubating",
    "Inferring",
    "Infusing",
    "Ionizing",
    "Jitterbugging",
    "Julienning",
    "Kneading",
    "Leavening",
    "Levitating",
    "Lollygagging",
    "Manifesting",
    "Marinating",
    "Meandering",
    "Metamorphosing",
    "Misting",
    "Moonwalking",
    "Moseying",
    "Mulling",
    "Mustering",
    "Musing",
    "Nebulizing",
    "Nesting",
    "Newspapering",
    "Noodling",
    "Nucleating",
    "Orbiting",
    "Orchestrating",
    "Osmosing",
    "Perambulating",
    "Percolating",
    "Perusing",
    "Philosophising",
    "Photosynthesizing",
    "Pollinating",
    "Pondering",
    "Pontificating",
    "Pouncing",
    "Precipitating",
    "Prestidigitating",
    "Processing",
    "Proofing",
    "Propagating",
    "Puttering",
    "Puzzling",
    "Quantumizing",
    "Razzle-dazzling",
    "Razzmatazzing",
    "Recombobulating",
    "Reticulating",
    "Roosting",
    "Ruminating",
    "Sauteing",
    "Scampering",
    "Schlepping",
    "Scurrying",
    "Seasoning",
    "Shenaniganing",
    "Shimmying",
    "Simmering",
    "Skedaddling",
    "Sketching",
    "Slithering",
    "Smooshing",
    "Sock-hopping",
    "Spelunking",
    "Spinning",
    "Sprouting",
    "Stewing",
    "Sublimating",
    "Swirling",
    "Swooping",
    "Symbioting",
    "Synthesizing",
    "Tempering",
    "Thinking",
    "Thundering",
    "Tinkering",
    "Tomfoolering",
    "Topsy-turvying",
    "Transfiguring",
    "Transmuting",
    "Twisting",
    "Undulating",
    "Unfurling",
    "Unravelling",
    "Vibing",
    "Waddling",
    "Wandering",
    "Warping",
    "Whatchamacalliting",
    "Whirlpooling",
    "Whirring",
    "Whisking",
    "Wibbling",
    "Working",
    "Wrangling",
    "Zesting",
    "Zigzagging",
];

fn try_render_mermaid_block(source: &str) -> Option<String> {
    use merman::ascii::{AsciiRenderOptions, HeadlessAsciiRenderer};
    HeadlessAsciiRenderer::new()
        .with_ascii_options(AsciiRenderOptions::unicode())
        .render_ascii_sync(source)
        .ok()
        .flatten()
}

fn preprocess_mermaid_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_block = false;
    let mut block_content = String::new();

    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        if !in_block && line.trim() == "```mermaid" {
            in_block = true;
            block_content.clear();
        } else if in_block && line.trim() == "```" {
            in_block = false;
            let source = if block_content.ends_with('\n') {
                &block_content[..block_content.len() - 1]
            } else {
                &block_content
            };
            if let Some(rendered) = try_render_mermaid_block(source) {
                out.push_str(&rendered);
            } else {
                out.push_str("```mermaid\n");
                out.push_str(&block_content);
                out.push_str("```");
            }
            if lines.peek().is_some() {
                out.push('\n');
            }
        } else if in_block {
            block_content.push_str(line);
            block_content.push('\n');
        } else {
            out.push_str(line);
            if lines.peek().is_some() {
                out.push('\n');
            }
        }
    }

    if in_block {
        out.push_str("```mermaid\n");
        out.push_str(&block_content);
    }

    out
}

pub fn render_assistant_text(text: &str, markdown: bool) -> String {
    if !markdown {
        return text.to_string();
    }

    static SKIN: std::sync::OnceLock<termimad::MadSkin> = std::sync::OnceLock::new();
    let preprocessed = preprocess_mermaid_blocks(text);
    let skin = SKIN.get_or_init(termimad::MadSkin::default);
    skin.term_text(&preprocessed).to_string()
}

pub fn parse_spinner_verbs(raw: Option<&str>) -> Vec<String> {
    let verbs: Vec<String> = raw
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect();
    if verbs.is_empty() {
        DEFAULT_SPINNER_VERBS
            .iter()
            .map(|verb| (*verb).to_string())
            .collect()
    } else {
        verbs
    }
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_CLEAR: &str = "\r\x1b[2K";

fn format_spinner_frame(frame: &str, verb: &str) -> String {
    format!("\r{frame} {verb}…")
}

struct SpinnerState {
    verbs: Vec<String>,
    next_verb: usize,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Receives an agent run's activity for display. Implementations format and
/// write; they never fail the run (write errors are ignored).
pub trait Renderer: Send {
    fn working(&mut self) {}
    fn working_done(&mut self) {}
    /// A fragment of the answer, as the provider produces it.
    ///
    /// Empty by default, so a renderer that only wants the finished answer,
    /// which is every terminal renderer here, is unaffected by streaming.
    /// Only text a user may see arrives; reasoning is filtered out upstream.
    fn assistant_delta(&mut self, _chunk: &str) {}
    /// The fragments delivered so far are withdrawn: the provider dropped
    /// the answer after `events` payloads and the loop is asking again,
    /// re-ask `reask` of `bound`.
    ///
    /// Empty by default, like `assistant_delta`, and for the same reason: a
    /// renderer that never showed the fragments has nothing to take back.
    /// The browser did show them, and without this it would stream the
    /// fresh answer onto the end of the dead one.
    fn assistant_withdrawn(&mut self, _events: usize, _reask: usize, _bound: usize) {}
    /// A message the person sent into this run has just joined the
    /// transcript. See `Agent::with_steer`.
    ///
    /// Empty by default: the terminal has no way to send one.
    fn steered(&mut self, _text: &str) {}
    fn tool(&mut self, name: &str, summary: &str);
    /// `tool`, plus the model's own description of the call when it gave
    /// one, for a renderer that can show it beside the name.
    ///
    /// Defaults to `tool` and drops the description. The terminal renderer
    /// keeps that default on purpose, so the CLI's output is byte for byte
    /// what it was; the browser overrides it and draws the phrase on the
    /// tool line, labelled as the model's words.
    fn tool_described(&mut self, name: &str, summary: &str, description: Option<&str>) {
        let _ = description;
        self.tool(name, summary);
    }
    /// A call is about to run. `name` and `description` are the values the
    /// `tool_described` for the same call will carry once it has a result.
    ///
    /// Empty by default. The terminal renderer says nothing until a call
    /// has a result, so the CLI's output is unchanged; the browser draws
    /// the line in an in-progress state and settles it when the result
    /// comes. The agent sends it after approval and before execution, so a
    /// call the policy asked about is not drawn as running while the
    /// approval card is still open, and a denied call never gets one.
    fn tool_starting(&mut self, _name: &str, _description: Option<&str>) {}
    /// Why the call just reported by `tool` was refused or failed, as one
    /// short line from `refusal_reason`.
    ///
    /// Empty by default. The terminal renderers print it under the tool
    /// line, because `write_file  denied` on its own leaves a person
    /// guessing between an approval they could give, a path outside the
    /// repository and a sandbox that cannot run. The browser is unchanged:
    /// it has the call's full result one click under the line.
    fn tool_refused(&mut self, _reason: &str) {}
    fn verify(&mut self, command: &str, passed: bool);
    fn notice(&mut self, text: &str);
    fn assistant(&mut self, text: &str);
    /// How full the context window is after the request that just went out.
    ///
    /// Empty by default. A terminal renderer that says nothing about it is
    /// unaffected; the browser draws a meter from it. Read `usage.source`
    /// before showing the number: it is either what the provider reported for
    /// a request that happened, or zorp's own arithmetic on string lengths,
    /// and those two must not be shown as the same kind of fact.
    fn context(&mut self, _usage: &crate::context_window::ContextUsage) {}

    /// A summary of the older conversation is being written, right now.
    ///
    /// Empty by default. The terminal prints a line; the browser puts the
    /// composer into a waiting state, because this is a model call the
    /// person did not ask for and it happens between their message and
    /// their answer. `messages` is how many are being summarized and
    /// `manual` says whether a person asked for this with `/compact`.
    fn compacting(&mut self, _messages: usize, _tokens_before: u64, _manual: bool) {}

    /// The summary landed, or it did not.
    ///
    /// `ok` false means the call failed or came back with something that
    /// was not a summary, and `reason` says which in the provider's own
    /// words. A failed summary never blocks a turn: stage one's
    /// deterministic elision is what the turn then runs on, which is what
    /// it ran on before any of this existed.
    fn compacted(&mut self, _result: &crate::context_window::CompactionOutcome) {}
}

/// Discards all activity. Used for subagents running on a background thread,
/// where interleaving raw stderr output from several concurrent runs would
/// be unreadable. Their progress is inspected via `monitor_subagents` instead.
pub struct NullRenderer;

impl Renderer for NullRenderer {
    fn tool(&mut self, _name: &str, _summary: &str) {}
    fn verify(&mut self, _command: &str, _passed: bool) {}
    fn notice(&mut self, _text: &str) {}
    fn assistant(&mut self, _text: &str) {}
}

/// The longest refusal reason a terminal line carries, in characters.
const REFUSAL_REASON_WIDTH: usize = 160;

/// The short reason a refused or failed call gave, for one terminal line.
///
/// `content` is the tool result exactly as the model gets it, and it is not
/// changed: this only reads it. The `denied: ` or `error: ` label goes, since
/// the tool line above already says which. Known secrets are redacted first,
/// over the whole text, so a secret cut in half by the clip cannot slip past.
/// Then the first line with anything on it is kept, without control or
/// bidirectional characters, because an error can quote arguments a model
/// wrote and those must not move the cursor or reorder the line. `None` when
/// there is nothing left to say.
pub(crate) fn refusal_reason(content: &str) -> Option<String> {
    let body = content
        .strip_prefix("denied: ")
        .or_else(|| content.strip_prefix("error: "))
        .unwrap_or(content);
    let redacted = crate::sandbox::redact_secrets(body);
    let line = redacted
        .lines()
        .map(crate::sessions::scrub)
        .find(|line| !line.is_empty())?;
    if line.chars().count() <= REFUSAL_REASON_WIDTH {
        return Some(line);
    }
    let kept: String = line.chars().take(REFUSAL_REASON_WIDTH - 3).collect();
    Some(format!("{}...", kept.trim_end()))
}

/// The line a terminal prints under a refused call.
fn refusal_line(reason: &str, color: bool) -> String {
    if color {
        format!("  {}", reason.dark_grey())
    } else {
        format!("  {reason}")
    }
}

/// Line-based renderer over any writer. Colors are applied only when `color`
/// is true; with `color = false` the output is byte-identical to the agent's
/// historical plain output, plus the one indented line `tool_refused` adds
/// under a refused call.
pub struct LineRenderer<W: Write> {
    out: W,
    color: bool,
}

impl<W: Write> LineRenderer<W> {
    pub fn new(out: W, color: bool) -> Self {
        LineRenderer { out, color }
    }

    fn bullet(&self) -> String {
        if self.color {
            format!("{}", "●".cyan())
        } else {
            "●".to_string()
        }
    }
}

impl<W: Write + Send> Renderer for LineRenderer<W> {
    fn tool(&mut self, name: &str, summary: &str) {
        let _ = writeln!(self.out, "{} {name}  {summary}", self.bullet());
    }

    fn tool_refused(&mut self, reason: &str) {
        let _ = writeln!(self.out, "{}", refusal_line(reason, self.color));
    }

    fn verify(&mut self, command: &str, passed: bool) {
        let word = if passed { "passed" } else { "failed" };
        let shown = if self.color {
            if passed {
                format!("{}", word.green())
            } else {
                format!("{}", word.red())
            }
        } else {
            word.to_string()
        };
        let _ = writeln!(self.out, "{} verify {command}  {shown}", self.bullet());
    }

    fn notice(&mut self, text: &str) {
        let shown = if self.color {
            format!("{}", text.dark_grey())
        } else {
            text.to_string()
        };
        let _ = writeln!(self.out, "{shown}");
    }

    fn compacting(&mut self, messages: usize, tokens_before: u64, manual: bool) {
        self.notice(&compacting_line(messages, tokens_before, manual));
    }

    fn compacted(&mut self, result: &crate::context_window::CompactionOutcome) {
        self.notice(&compacted_line(result));
    }

    fn assistant(&mut self, text: &str) {
        let rendered = render_assistant_text(text, self.color);
        let _ = writeln!(self.out, "{rendered}");
    }
}

struct SpinnerRenderer<W: Write + Send + 'static> {
    out: Arc<Mutex<W>>,
    color: bool,
    spinner: SpinnerState,
}

impl<W: Write + Send + 'static> SpinnerRenderer<W> {
    fn new(out: W, color: bool, verbs: Vec<String>) -> Self {
        Self {
            out: Arc::new(Mutex::new(out)),
            color,
            spinner: SpinnerState {
                verbs: if verbs.is_empty() {
                    parse_spinner_verbs(None)
                } else {
                    verbs
                },
                next_verb: 0,
                stop: None,
                thread: None,
            },
        }
    }

    fn write_raw(&self, text: &str) {
        if let Ok(mut out) = self.out.lock() {
            let _ = write!(out, "{text}");
            let _ = out.flush();
        }
    }

    fn stop_spinner(&mut self) {
        if let Some(thread) = self.spinner.thread.take() {
            if let Some(stop) = self.spinner.stop.take() {
                let _ = stop.send(());
            }
            let _ = thread.join();
            self.write_raw(SPINNER_CLEAR);
        }
    }

    fn start_spinner(&mut self) {
        if self.spinner.thread.is_some() {
            return;
        }
        let (stop, wakeup) = mpsc::channel();
        let (started, started_rx) = mpsc::sync_channel(0);
        let out = Arc::clone(&self.out);
        let verb = self.spinner.verbs[self.spinner.next_verb].clone();
        self.spinner.next_verb = (self.spinner.next_verb + 1) % self.spinner.verbs.len();
        self.spinner.thread = Some(thread::spawn(move || {
            let mut frame = 0;
            loop {
                let text = format_spinner_frame(SPINNER_FRAMES[frame], &verb);
                let wrote = out
                    .lock()
                    .ok()
                    .is_some_and(|mut out| write!(out, "{text}").and_then(|_| out.flush()).is_ok());
                if !wrote {
                    break;
                }
                frame = (frame + 1) % SPINNER_FRAMES.len();
                let _ = started.send(());
                match wakeup.recv_timeout(Duration::from_millis(120)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        }));
        self.spinner.stop = Some(stop);
        let _ = started_rx.recv();
    }

    fn bullet(&self) -> String {
        if self.color {
            format!("{}", "●".cyan())
        } else {
            "●".to_string()
        }
    }
}

impl<W: Write + Send + 'static> Drop for SpinnerRenderer<W> {
    fn drop(&mut self) {
        self.stop_spinner();
    }
}

impl<W: Write + Send + 'static> Renderer for SpinnerRenderer<W> {
    fn working(&mut self) {
        self.start_spinner();
    }

    fn working_done(&mut self) {
        self.stop_spinner();
    }

    fn tool(&mut self, name: &str, summary: &str) {
        self.stop_spinner();
        if let Ok(mut out) = self.out.lock() {
            let _ = writeln!(out, "{} {name}  {summary}", self.bullet());
        }
    }

    fn tool_refused(&mut self, reason: &str) {
        self.stop_spinner();
        if let Ok(mut out) = self.out.lock() {
            let _ = writeln!(out, "{}", refusal_line(reason, self.color));
        }
    }

    fn verify(&mut self, command: &str, passed: bool) {
        self.stop_spinner();
        let word = if passed { "passed" } else { "failed" };
        let shown = if self.color {
            if passed {
                format!("{}", word.green())
            } else {
                format!("{}", word.red())
            }
        } else {
            word.to_string()
        };
        if let Ok(mut out) = self.out.lock() {
            let _ = writeln!(out, "{} verify {command}  {shown}", self.bullet());
        }
    }

    fn notice(&mut self, text: &str) {
        self.stop_spinner();
        let shown = if self.color {
            format!("{}", text.dark_grey())
        } else {
            text.to_string()
        };
        if let Ok(mut out) = self.out.lock() {
            let _ = writeln!(out, "{shown}");
        }
    }

    fn assistant(&mut self, text: &str) {
        self.stop_spinner();
        if let Ok(mut out) = self.out.lock() {
            let rendered = render_assistant_text(text, self.color);
            let _ = writeln!(out, "{rendered}");
        }
    }

    fn compacting(&mut self, messages: usize, tokens_before: u64, manual: bool) {
        self.notice(&compacting_line(messages, tokens_before, manual));
    }

    fn compacted(&mut self, result: &crate::context_window::CompactionOutcome) {
        self.notice(&compacted_line(result));
    }
}

/// The two lines a terminal shows for a compaction.
///
/// One wording, shared by both terminal renderers, so the CLI's one-shot
/// output and its chat REPL do not describe the same event two ways.
///
/// The summary itself is never printed. It is a page of text, the terminal
/// is where the conversation is, and a summary of the conversation printed
/// into the conversation reads like part of it. The line says a model wrote
/// it and says the transcript is still on disk, which is what a reader
/// needs to know to go and check.
fn compacting_line(messages: usize, tokens_before: u64, manual: bool) -> String {
    let why = if manual {
        "asked for"
    } else {
        "window filling"
    };
    format!(
        "compacting: summarizing {messages} older messages ({why}, about {tokens_before} tokens)"
    )
}

fn compacted_line(result: &crate::context_window::CompactionOutcome) -> String {
    if result.ok {
        format!(
            "compacted: about {} tokens, down from {}. The summary is model-written and the \
             full transcript is still on disk.",
            result.tokens_after, result.tokens_before
        )
    } else {
        format!(
            "compaction failed: {}. Older material was elided instead.",
            result.reason.as_deref().unwrap_or("no reason given")
        )
    }
}

/// A boxed renderer over stderr, colored only when stderr is a TTY.
pub fn stderr_renderer() -> Box<dyn Renderer> {
    let color = io::stderr().is_terminal();
    Box::new(LineRenderer::new(io::stderr(), color))
}

/// A spinner renderer for the interactive chat's TTY-backed stdout path.
pub fn chat_spinner_renderer(verbs: Vec<String>) -> Box<dyn Renderer> {
    Box::new(SpinnerRenderer::new(io::stdout(), true, verbs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Clone)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Capture {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Vec::new())))
        }

        fn contents(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("write failed"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn render_plain(f: impl FnOnce(&mut LineRenderer<&mut Vec<u8>>)) -> String {
        let mut buf = Vec::new();
        {
            let mut r = LineRenderer::new(&mut buf, false);
            f(&mut r);
        }
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn plain_tool_line_matches_legacy_format() {
        let s = render_plain(|r| r.tool("read_file", "1 lines"));
        assert_eq!(s, "● read_file  1 lines\n");
    }

    /// The tool line is what it always was, and the reason goes under it.
    #[test]
    fn a_refused_call_shows_its_reason_under_the_tool_line() {
        let out = render_plain(|r| {
            r.tool("write_file", "denied");
            r.tool_refused("approval required");
        });
        assert_eq!(out, "● write_file  denied\n  approval required\n");
    }

    #[test]
    fn a_refusal_reason_is_the_first_line_without_its_label() {
        assert_eq!(
            refusal_reason("denied: approval required").as_deref(),
            Some("approval required")
        );
        assert_eq!(
            refusal_reason("error: path '../x' escapes the repository root").as_deref(),
            Some("path '../x' escapes the repository root")
        );
        assert_eq!(
            refusal_reason("error: first line\nsecond line\nthird").as_deref(),
            Some("first line")
        );
        assert_eq!(refusal_reason("denied: \n\n"), None);
        assert_eq!(refusal_reason(""), None);
    }

    /// An error can quote what a model wrote. It stays on one bounded line
    /// and cannot move the cursor or reorder what is drawn after it.
    #[test]
    fn a_refusal_reason_is_bounded_and_carries_no_control_characters() {
        let long = format!("error: {}", "x".repeat(5000));
        let reason = refusal_reason(&long).unwrap();
        assert_eq!(reason.chars().count(), REFUSAL_REASON_WIDTH);
        assert!(reason.ends_with("..."));

        let hostile = "error: bad \u{1b}[2Jpath \u{202e}evil\r\nnext";
        let reason = refusal_reason(hostile).unwrap();
        assert!(!reason.chars().any(|c| c.is_control()), "{reason:?}");
        assert!(!reason.contains('\u{202e}'), "{reason:?}");
        assert!(reason.starts_with("bad "), "{reason:?}");
    }

    #[test]
    fn plain_verify_line_reports_pass_and_fail() {
        assert_eq!(
            render_plain(|r| r.verify("cargo test", true)),
            "● verify cargo test  passed\n"
        );
        assert_eq!(
            render_plain(|r| r.verify("cargo test", false)),
            "● verify cargo test  failed\n"
        );
    }

    #[test]
    fn plain_notice_and_assistant_are_raw_text() {
        assert_eq!(render_plain(|r| r.notice("hello")), "hello\n");
        assert_eq!(render_plain(|r| r.assistant("answer")), "answer\n");
    }

    #[test]
    fn color_output_contains_ansi_escapes() {
        let mut buf = Vec::new();
        {
            let mut r = LineRenderer::new(&mut buf, true);
            r.tool("read_file", "x");
        }
        let s = String::from_utf8(buf).unwrap();
        assert!(
            s.contains('\u{1b}'),
            "colored output should contain ANSI escapes"
        );
        assert!(s.contains("read_file"));
    }

    #[test]
    fn spinner_verbs_use_full_defaults_when_unconfigured() {
        let verbs = parse_spinner_verbs(None);
        assert!(verbs.len() > 100);
        assert_eq!(verbs.first().map(String::as_str), Some("Accomplishing"));
        assert_eq!(verbs.last().map(String::as_str), Some("Zigzagging"));
        assert!(verbs.iter().any(|verb| verb == "Beboppin'"));
        assert!(verbs.iter().any(|verb| verb == "Razzle-dazzling"));
    }

    #[test]
    fn spinner_verbs_trim_and_ignore_empty_custom_entries() {
        assert_eq!(
            parse_spinner_verbs(Some(" Brewing, , Refactoring ,, ")),
            vec!["Brewing", "Refactoring"]
        );
    }

    #[test]
    fn spinner_verbs_fall_back_when_custom_value_has_no_entries() {
        assert_eq!(parse_spinner_verbs(Some(" ,  , "))[0], "Accomplishing");
    }

    #[test]
    fn spinner_frame_contains_frame_and_verb() {
        assert_eq!(format_spinner_frame("⠋", "Brewing"), "\r⠋ Brewing…");
    }

    #[test]
    fn spinner_clear_sequence_erases_the_temporary_line() {
        assert_eq!(SPINNER_CLEAR, "\r\x1b[2K");
    }

    #[test]
    fn disabled_spinner_preserves_plain_output_after_lifecycle_hooks() {
        let mut buf = Vec::new();
        {
            let mut r = LineRenderer::new(&mut buf, false);
            r.working();
            r.tool("read_file", "1 lines");
            r.notice("hello");
            r.assistant("answer");
            r.working_done();
        }
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "● read_file  1 lines\nhello\nanswer\n"
        );
    }

    #[test]
    fn enabled_spinner_writes_to_its_renderer_sink_and_clears_before_output() {
        let capture = Capture::new();
        let mut renderer =
            SpinnerRenderer::new(capture.clone(), false, vec!["Brewing".to_string()]);

        renderer.working();
        renderer.notice("ready");

        assert_eq!(capture.contents(), "\r⠋ Brewing…\r\x1b[2Kready\n");
    }

    /// The chat renderer shows the reason the same way the one-shot one does.
    #[test]
    fn the_spinner_renderer_shows_a_refusal_reason_under_the_tool_line() {
        let capture = Capture::new();
        let mut renderer =
            SpinnerRenderer::new(capture.clone(), false, vec!["Brewing".to_string()]);

        renderer.tool("write_file", "denied");
        renderer.tool_refused("approval required");

        assert_eq!(
            capture.contents(),
            "● write_file  denied\n  approval required\n"
        );
    }

    #[test]
    fn enabled_spinner_keeps_one_verb_for_the_whole_model_wait() {
        let capture = Capture::new();
        let mut renderer = SpinnerRenderer::new(
            capture.clone(),
            false,
            vec!["Brewing".to_string(), "Cooking".to_string()],
        );

        renderer.working();
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !capture.contents().contains("⠙ Brewing…") && std::time::Instant::now() < deadline
        {
            thread::yield_now();
        }
        renderer.working_done();

        let output = capture.contents();
        assert!(output.contains("⠋ Brewing…"));
        assert!(output.contains("⠙ Brewing…"));
        assert!(!output.contains("Cooking"));
    }

    #[test]
    fn enabled_spinner_advances_verb_between_model_waits() {
        let capture = Capture::new();
        let mut renderer = SpinnerRenderer::new(
            capture.clone(),
            false,
            vec!["Brewing".to_string(), "Cooking".to_string()],
        );

        renderer.working();
        renderer.working_done();
        renderer.working();
        renderer.working_done();

        let output = capture.contents();
        assert!(output.contains("⠋ Brewing…"));
        assert!(output.contains("⠋ Cooking…"));
    }

    #[test]
    fn enabled_spinner_ignores_repeated_starts() {
        let capture = Capture::new();
        let mut renderer =
            SpinnerRenderer::new(capture.clone(), false, vec!["Brewing".to_string()]);

        renderer.working();
        let first_frame = capture.contents();
        renderer.working();
        renderer.working_done();

        assert_eq!(first_frame, "\r⠋ Brewing…");
        assert_eq!(capture.contents(), "\r⠋ Brewing…\r\x1b[2K");
    }

    #[test]
    fn dropping_an_active_spinner_stops_and_clears_its_sink() {
        let capture = Capture::new();
        {
            let mut renderer =
                SpinnerRenderer::new(capture.clone(), false, vec!["Brewing".to_string()]);
            renderer.working();
        }

        assert_eq!(capture.contents(), "\r⠋ Brewing…\r\x1b[2K");
    }

    #[test]
    fn spinner_worker_write_error_is_joined_during_cleanup() {
        let mut renderer = SpinnerRenderer::new(FailingWriter, false, vec!["Brewing".to_string()]);

        renderer.working();
        renderer.working_done();
        assert!(renderer.spinner.thread.is_none());
    }

    #[test]
    fn render_assistant_text_preserves_plain_output_when_markdown_disabled() {
        let input = "```mermaid\ngraph TD\nA --> B\n```";
        assert_eq!(render_assistant_text(input, false), input);
    }

    #[test]
    fn render_assistant_text_renders_simple_mermaid_when_enabled() {
        let rendered = render_assistant_text("```mermaid\ngraph TD\nA --> B\n```", true);
        assert!(rendered.contains("A"));
        assert!(rendered.contains("B"));
        assert!(rendered.contains('┌') || rendered.contains('│') || rendered.contains('─'));
        assert!(!rendered.contains("```mermaid"));
    }

    #[test]
    fn render_assistant_text_preserves_invalid_mermaid_block_when_enabled() {
        let input = "```mermaid\nthis is not valid mermaid\n```";
        let rendered = render_assistant_text(input, true);
        assert!(rendered.contains("this is not valid mermaid"));
        assert!(!rendered.contains("error"));
    }

    #[test]
    fn render_assistant_text_formats_markdown_when_enabled() {
        let rendered = render_assistant_text("# Title\n\n- item", true);
        assert!(rendered.contains("Title"));
        assert!(rendered.contains("item"));
        assert_ne!(rendered, "# Title\n\n- item");
    }

    #[test]
    fn render_assistant_text_keeps_markdown_rendering_after_mermaid_preprocessing() {
        let rendered = render_assistant_text(
            "# Title\n\n```mermaid\ngraph TD\nA --> B\n```\n\n- item",
            true,
        );
        assert!(rendered.contains("Title"));
        assert!(rendered.contains("item"));
        assert!(rendered.contains("A"));
        assert!(rendered.contains("B"));
    }
}
