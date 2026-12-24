use serde::Serialize;

/// One finding, flattened for the wire.
///
/// A separate type from `zorp_agent::PanelFinding` so the JSON the browser
/// parses is this crate's contract rather than whatever shape the agent
/// crate happens to have today.
#[derive(Debug, Clone, Serialize)]
pub struct PanelFindingFrame {
    pub severity: String,
    pub claim: String,
    pub locus: String,
}

impl From<&zorp_agent::PanelFinding> for PanelFindingFrame {
    fn from(f: &zorp_agent::PanelFinding) -> Self {
        PanelFindingFrame {
            severity: f.severity.as_str().to_string(),
            claim: f.claim.clone(),
            locus: f.locus.clone(),
        }
    }
}

/// One locus and the lenses that raised it.
#[derive(Debug, Clone, Serialize)]
pub struct AgreementFrame {
    pub locus: String,
    pub lenses: Vec<String>,
    pub highest: String,
}

impl From<&zorp_agent::Agreement> for AgreementFrame {
    fn from(a: &zorp_agent::Agreement) -> Self {
        AgreementFrame {
            locus: a.locus.clone(),
            lenses: a.lenses.clone(),
            highest: a.highest.as_str().to_string(),
        }
    }
}

/// One recalled message, flattened for the wire.
///
/// The provenance the model was shown, so the person can check it: which
/// conversation, where in it, who wrote it, when, and how close the match
/// was. `author` is "you" or "the assistant", spelled out rather than left
/// as a role name, because the difference between a thing the user said and
/// a thing a model said is the whole point of showing this at all.
///
/// A separate type from `zorp_recall::Passage` so the JSON the browser
/// parses is this crate's contract, the same reason `PanelFindingFrame`
/// exists.
#[derive(Debug, Clone, Serialize)]
pub struct MemoryCitationFrame {
    pub conversation_id: String,
    pub title: String,
    pub seq: i64,
    pub author: String,
    /// `YYYY-MM-DD`, or empty when the store recorded no date.
    pub when: String,
    pub text: String,
    pub score: f32,
}

#[cfg(feature = "memory")]
impl From<&crate::memory::Citation> for MemoryCitationFrame {
    fn from(c: &crate::memory::Citation) -> Self {
        MemoryCitationFrame {
            conversation_id: c.conversation_id.clone(),
            title: c.title.clone(),
            seq: c.seq,
            author: c.author.to_string(),
            when: c.when.clone(),
            text: c.text.clone(),
            score: c.score,
        }
    }
}

/// One input an attempt was recorded as having run under.
///
/// The value is flattened to a string for display. The ledger view puts
/// it on the page and does nothing else with it, so the type it was
/// stored under buys the reader nothing here.
#[derive(Debug, Clone, Serialize)]
pub struct ConditionFrame {
    pub key: String,
    pub value: String,
}

/// One forecast, as recorded before the attempt ran.
///
/// `assumptions` is missing on purpose. It is the one model-authored
/// text column on this table, and the way to keep integrity rules 5 and
/// 7 easy to check is for no read path to name it.
#[derive(Debug, Clone, Serialize)]
pub struct ExpectationFrame {
    pub metric_key: String,
    pub expected_value: f64,
    pub interval_low: f64,
    pub interval_high: f64,
    pub confidence: f64,
}

/// One recorded outcome.
#[derive(Debug, Clone, Serialize)]
pub struct MetricFrame {
    pub key: String,
    pub value: String,
}

/// One attempt, with what went in and what came out.
#[derive(Debug, Clone, Serialize)]
pub struct ExperimentFrame {
    pub id: String,
    pub status: String,
    pub conditions: Vec<ConditionFrame>,
    pub expectations: Vec<ExpectationFrame>,
    pub metrics: Vec<MetricFrame>,
}

/// A track's whole recorded ledger, as the browser reads it back.
///
/// `present` is not cosmetic. An empty ledger is the honest state for a
/// record nobody has fed, and a missing run record is a different fact,
/// so the page must be able to tell them apart.
///
/// `forecasting` says whether the server would ask for a forecast on the
/// next attempt, which is what decides whether `expectations` can ever
/// be non-empty. It is read from the server's environment and reported,
/// never set from here: forecasting costs a model call on every attempt
/// and stays off unless the person running the server said otherwise.
///
/// Declared here rather than beside the reader that fills it in, for the
/// reason `InvestigateDone` is: these travel on the event stream now, so
/// the browser bundle has to know the shape whatever this crate was
/// built with. The conversions that produce one stay behind `research`.
#[derive(Debug, Clone, Serialize)]
pub struct LedgerFrame {
    pub track_id: String,
    pub present: bool,
    pub forecasting: bool,
    pub experiments: Vec<ExperimentFrame>,
}

/// One frame on the SSE stream.
///
/// `seq` is monotonic per session so a browser that reconnects can send
/// `Last-Event-ID` and receive only what it missed.
#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub seq: u64,
    #[serde(flatten)]
    pub kind: EventKind,
}

/// The first six variants map one to one onto the agent's `Renderer` trait,
/// which is the point: the browser sees exactly what the terminal sees.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    Working,
    WorkingDone,
    Tool {
        name: String,
        summary: String,
        /// The model's own description of its call, from the call's
        /// `description` argument, when it gave one.
        ///
        /// Model-authored and display only. The browser draws it on the
        /// tool line in place of the code-derived phrase, labelled as the
        /// model's words, with the verbatim command still under the line.
        /// Nothing but the browser reads it.
        #[serde(skip_serializing_if = "Option::is_none")]
        phrase: Option<String>,
    },
    /// A tool call is about to run: approval, where the policy asked for
    /// it, has let it through, and the tool has not started.
    ///
    /// `name` and `phrase` are the values the `Tool` frame for the same
    /// call carries once it has a result. The browser draws the line in an
    /// in-progress state on this frame and settles it on that one.
    ToolStarted {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        phrase: Option<String>,
    },
    Verify {
        command: String,
        passed: bool,
    },
    Notice {
        text: String,
    },
    /// A fragment of the answer, as the provider produces it.
    ///
    /// A preview, not the answer. The browser shows these as they land and
    /// then replaces them with the `Assistant` text below, which is the one
    /// authoritative statement of what the model said. Treating deltas as
    /// final is how a dropped frame becomes a silently truncated answer.
    AssistantDelta {
        text: String,
    },
    /// The fragments streamed so far are withdrawn.
    ///
    /// The provider dropped the answer after `events` payloads had been
    /// delivered, and the agent loop is asking again, re-ask `reask` of
    /// `bound`. The browser has those fragments on the page as an in-progress
    /// message and must take them down before the fresh answer streams, or
    /// the start of the new answer lands on the end of the dead one. Numbers
    /// only: the sentence the page shows is the page's own.
    AssistantWithdrawn {
        events: usize,
        reask: usize,
        bound: usize,
    },
    Assistant {
        text: String,
    },
    /// A message the person sent into this turn has joined the transcript,
    /// at this point in the stream. Their own words, exactly as stored.
    Steered {
        text: String,
    },
    /// The agent has parked on an approval-gated tool and is waiting for a
    /// decision from the browser.
    ApprovalRequest {
        id: String,
        tool: String,
        arguments: String,
    },
    /// How full the context window is.
    ///
    /// `source` is load bearing and must reach the page: `reported` is what
    /// the provider said the last request cost, `estimated` is zorp counting
    /// bytes over four. A meter that draws them identically is claiming a
    /// precision it does not have.
    ///
    /// `limit_tokens` is absent when nobody has said how large the window is,
    /// which is the default. zorp talks to arbitrary endpoints and there is no
    /// reliable way to ask one, so it never guesses; the browser then shows
    /// what was used and says the window is unset instead of inventing a
    /// denominator.
    Context {
        used_tokens: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit_tokens: Option<u64>,
        source: String,
    },
    /// A summary of the older conversation is being written, right now.
    ///
    /// A model call the person did not ask for, between their message and
    /// their answer, so the page says so and holds the send button rather
    /// than looking hung. `manual` is true when they asked with `/compact`.
    Compacting {
        messages: usize,
        tokens_before: u64,
        manual: bool,
    },
    /// The summary landed, or it did not.
    ///
    /// `summary` is model-authored text and the browser labels it as such,
    /// drawn as plain text and never through the markdown renderer: a
    /// summary drawn as headings and lists starts to look like part of the
    /// conversation, and the point of the marker is that it is not.
    ///
    /// `ok` false carries `reason` in the provider's own words, and the
    /// turn went ahead anyway on stage one's elision.
    Compacted {
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        boundary_seq: Option<i64>,
        tokens_before: u64,
        tokens_after: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        manual: bool,
    },
    /// One reviewer on a review panel has started.
    ///
    /// A panel is several agents working at once, so the browser needs a
    /// per reviewer signal rather than the single `Working` a turn emits.
    /// Without it a five reviewer panel shows one spinner for two minutes
    /// and no sign that four of them already finished.
    ReviewerStarted {
        lens: String,
    },
    /// One reviewer came back with a readable verdict.
    ///
    /// `findings` is already parsed, so the browser never sees the raw
    /// answer unless it asks. The count is what the live view shows.
    ReviewerFinished {
        lens: String,
        findings: Vec<PanelFindingFrame>,
        answer: String,
    },
    /// One reviewer did not come back with anything countable.
    ///
    /// Sent, not swallowed. A panel of five where two failed is not a
    /// panel of three, and a browser that only hears about successes
    /// would draw it as one.
    ReviewerFailed {
        lens: String,
        why: String,
    },
    /// The panel finished. Carries what only the whole set can say.
    PanelDone {
        target: String,
        lenses_requested: usize,
        verdicts: usize,
        /// True only when every requested reviewer returned a verdict.
        /// The browser must show a partial panel as partial: two of two
        /// agreeing is a weaker claim than two of five.
        complete: bool,
        /// Loci more than one lens raised, computed in code. Never asked
        /// of a model, because reviewers that negotiate agreement are one
        /// reviewer.
        agreements: Vec<AgreementFrame>,
    },
    /// One Zorp mode attempt finished, meaning one `investigate` run.
    ///
    /// `approved` is whether the post-attempt checkpoint kept the track
    /// alive. `None` means the attempt did not get that far, and an
    /// `Error` frame follows saying why. It matters that this frame goes
    /// out either way: conditions are recorded before the work starts,
    /// so an attempt that fell over still left something in the ledger,
    /// and a browser that only heard about successes would show nothing
    /// for it.
    ///
    /// The ledger itself is not in here. It is read back through
    /// `GET /api/investigate/ledger`, which is a reader the page can ask
    /// again without running anything.
    ///
    /// Declared whatever this crate was built with. The server only ever
    /// emits it under the `research` feature, but the browser bundle is
    /// one artifact and must know the shape either way.
    InvestigateDone {
        track_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        approved: Option<bool>,
        /// The attempt did not run because nothing had committed a metric
        /// and a kill threshold for this question: none was typed, none
        /// was on record, and the model would not propose one it was
        /// confident enough about.
        ///
        /// A flag rather than a sentence the browser matches on. The
        /// escalation opens a form, so the page has to recognise this
        /// exact case reliably, and two copies of an error string drifting
        /// apart would fail by silently never opening it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        needs_prereg: bool,
        /// The write-up the attempts produced, as a path the artifact
        /// pane can open. `None` when the track was killed (a breach is
        /// the answer, and no draft is written for one) or when the
        /// writing stage could not finish.
        ///
        /// A path rather than the text. The pane already serves files
        /// under the workspace and re-reads them, so sending the prose
        /// through the event stream would put a second copy of it on the
        /// page that goes stale the moment `critique` revises the file.
        #[serde(skip_serializing_if = "Option::is_none")]
        artifact: Option<String>,
    },
    /// A Zorp mode run reached a new stage, and here is where it is.
    ///
    /// Sent from the run thread as it goes, so the page can draw a run in
    /// progress instead of two minutes of nothing followed by a verdict.
    /// It carries no prose: the phase is one of a fixed set of names this
    /// crate chooses, and the sentence a reader sees is the page's own.
    /// The model's own account of what it is doing already streams as
    /// `Assistant` text underneath.
    ///
    /// `ledger` is present only on `attempt-finished`, and it is there
    /// rather than fetched because of a lock. `read_ledger` opens the
    /// project, the run thread is already holding that lock, and a second
    /// open would deadlock; the run thread reads through the handle it
    /// has and sends the answer out. `GET /api/investigate/ledger` is
    /// still the reader for a run that is over.
    ///
    /// Declared whatever this crate was built with, for the same reason
    /// `InvestigateDone` is: the browser bundle is one artifact.
    InvestigateProgress {
        track_id: String,
        /// `prereg`, `attempt-started`, `attempt-finished`, `write-up`,
        /// `critique`. A closed set, matched on by the page.
        phase: String,
        /// Which attempt this is, 1-based, and how many the run will make.
        /// Absent on the phases that are not an attempt.
        #[serde(skip_serializing_if = "Option::is_none")]
        attempt: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        of: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ledger: Option<LedgerFrame>,
    },
    /// A research checkpoint is waiting on a person.
    ///
    /// The track-granularity twin of `ApprovalRequest`, and a different
    /// question: that one asks whether a tool call may run, this one asks
    /// whether a track stays alive. Answering no kills it, which is why
    /// the two are separate frames and separate cards rather than one
    /// widget wearing two labels.
    ///
    /// `prompt` is composed in `zorp-track` out of the recorded metric,
    /// the pre-registered threshold and the attempt's own summary, so it
    /// holds model-authored text and the page draws it through
    /// `textContent` like any other.
    CheckpointRequest {
        id: String,
        /// Which checkpoint this is: `investigate-prereg` before the first
        /// attempt, `investigate` after each one, and whatever `co_write`
        /// and `critique` name theirs.
        kind: String,
        prompt: String,
    },
    /// This turn was told to look at earlier conversations, and here is
    /// exactly what it found.
    ///
    /// Sent before the model is called, and sent even when the answer is
    /// nothing, because "memory was on and found nothing" and "memory was
    /// off" are different states and a user who cannot tell them apart
    /// cannot tell whether an answer used their history.
    ///
    /// `unavailable` carries the reason a recall could not run at all, most
    /// often no local embedder. The turn goes ahead without memory rather
    /// than failing, and this is the only thing that says so.
    ///
    /// The snippets are text a model wrote or a page the agent fetched, so
    /// the browser draws every one of them through `textContent`.
    Memory {
        used: Vec<MemoryCitationFrame>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unavailable: Option<String>,
    },
    /// This session now has a short, model-written name, and here it is.
    ///
    /// Sent after `Done`, because the title is asked for once the turn has
    /// an answer to read and the turn must not wait on it. Sent only when
    /// one was actually written: a failed, empty or declined titling call
    /// sends nothing at all and the sidebar keeps showing the first
    /// message, which is the correct thing for it to be showing.
    ///
    /// The text came from a model, so the browser puts it on the page
    /// through `textContent` like every other line a model wrote. It is
    /// display only: `sessions.task` still holds the verbatim first message
    /// and it is `task`, not this, that the recall index reads.
    SessionTitle {
        title: String,
    },
    Error {
        message: String,
    },
    /// A human pressed stop and the run ended because of it.
    ///
    /// Separate from `Error` because it is not one. The agent reports a
    /// cancelled run as an outcome like any other, and sending that down as an
    /// error card put "cancelled" under a "Something went wrong" heading for
    /// something the user did on purpose. `Done` still follows: a stopped turn
    /// is still a turn that ended.
    Stopped,
    Done,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(phrase: Option<&str>) -> String {
        serde_json::to_string(&Event {
            seq: 1,
            kind: EventKind::Tool {
                name: "run_command(ls)".into(),
                summary: "exited 0".into(),
                phrase: phrase.map(str::to_string),
            },
        })
        .unwrap()
    }

    /// A phrase travels as `phrase`, and a call without one keeps the wire
    /// shape the browser already parses: no key at all, not `null`.
    #[test]
    fn a_phrase_is_a_key_only_when_the_model_gave_one() {
        let with = tool(Some("Listing files"));
        assert!(with.contains("\"phrase\":\"Listing files\""), "{with}");
        let without = tool(None);
        assert!(!without.contains("phrase"), "{without}");
        assert_eq!(
            without,
            "{\"seq\":1,\"type\":\"tool\",\"name\":\"run_command(ls)\",\"summary\":\"exited 0\"}"
        );
    }
}
