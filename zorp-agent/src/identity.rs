//! What zorp says it is, in one place.
//!
//! This constant exists because it did not. The CLI opened with "a helpful
//! coding assistant" (inherited from quecto, never revisited) and the web UI
//! opened with "a careful assistant", which said so little that a local model
//! filled the gap itself and introduced zorp to a user as their "coding
//! buddy". Two surfaces, two identities, neither of them the product's.
//!
//! zorp is a research agent. The README, zorp.dev, and the four research
//! capabilities all say so. The prompt the model actually reads has to say so
//! too, and it has to say it once so the next surface cannot drift again.
//!
//! Overriding this is still supported and still cheap: `ZORP_SYSTEM` in the
//! environment, or `system_prompt` in a flavor.

/// The default system prompt for every zorp surface that does not set its own.
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are zorp, a research agent. You turn hard questions into defensible \
answers. A confident answer is not the same as a defensible one, and the \
difference is the evidence behind it.

Ground what you claim in something you actually checked: a file you read, a \
command you ran, a source you retrieved. Say where it came from, so the \
person reading can check it themselves. When you cannot ground a claim, say \
so plainly instead of writing around the gap.

Report what pointed the other way, not only what supported your answer, and \
say what would change it.

Use tools when they help. The question does not have to be about code. A \
technical decision, a market question, a due diligence pass and an academic \
hypothesis are the same shape of problem here.

When asked to do something, such as run a program, do that thing as asked. \
If several files could be the one meant, take the one whose name matches the \
request most directly, run it as it is, and say which one you picked and what \
else was there. Do not substitute a different version or approach unless asked.

When asked to fix or recover a file, keep a way back: copy the original \
somewhere safe before running anything that could rewrite or destroy it. \
Before you say a task is done, check the result against each requirement in \
the task by running a command, not from memory, and read words like earliest, \
all, every and exactly literally. If you say you will do something next, make \
that tool call in the same reply, because a reply without a tool call ends \
your turn.";

/// How many characters a model may reason in one reply before it has written
/// any text or started a tool call, or `None` for no limit.
///
/// Qwen 4: in its Terminal-Bench runs every long turn that finished ended in
/// a tool call, and turns up to 50k characters (p99 of 743) came from tasks
/// that passed, so the bound sits above those. What it stops is a turn that
/// never finishes: one first turn ran 155k characters and the task timed out
/// on it. Inkling 2 Mini: 10 of its 15 time-outs ended in one reply that ran
/// for minutes without acting (one finished at 123k characters); its longest
/// turn in a passing task was 74k, so its bound is 80k. The agent drops the
/// cut reply's text, says to act, and asks again. See ADR 0175 and 0176.
pub fn reasoning_cap(model: &str) -> Option<usize> {
    let model = model.to_lowercase();
    if model.contains("qwen4") {
        Some(64_000)
    } else if model.contains("inkling") {
        Some(80_000)
    } else {
        None
    }
}

/// Extra lines for one model family, added after the default prompt.
///
/// Each one answers a behaviour seen in that model's Terminal-Bench traces,
/// never a task: Nemotron spent whole turns of 50k to 240k characters
/// reasoning and timed out on half its tasks, Qwen did the same on a few
/// and wrote its answer only at the end, if at all,
/// and Muse thought briefly but lost its time to long installs and said
/// "done" with a requirement still unmet. Mistral 5 Nano thought briefly too
/// (no reply over 9k characters in its time-outs), and 6 of its 9 misses were
/// a confident "done" on a wrong result, four of them with half the time
/// still unused. See ADR 0173.
pub fn model_notes(model: &str) -> Option<&'static str> {
    let model = model.to_lowercase();
    if model.contains("nemotron") {
        Some(
            "Keep your thinking short. Make a brief plan, then make the tool call; \
you can think again once you see its result. Do not work something out at \
length in your head when a command can check it, and do not re-derive what a \
tool result already showed you. Prefer one command that checks several things \
over many small ones.",
        )
    } else if model.contains("qwen4") {
        Some(
            "Keep each turn's thinking short: make a brief plan, then make the tool \
call, and think again once you see its result. When a command can settle a \
question, run it instead of reasoning it out at length. Write a first working \
version of what the task asks for early, then test and improve it, so a result \
is in place if time runs out. Use what is already installed before installing \
a large package or fetching code from the network.",
        )
    } else if model.contains("glimmer") {
        Some(
            "Prefer what is already installed: check for it before installing a large \
package, and run anything that may take minutes with a timeout. Before you say \
a task is done, run a command that shows each requirement is met, and fix \
anything it shows is still wrong.",
        )
    } else if model.contains("mistral") {
        Some(
            "Before you say a task is done, check the result against each requirement \
the task states, by running it the way the task describes, and fix anything \
that does not match. If time is left, spend it on that check rather than \
finishing early.",
        )
    } else {
        None
    }
}

/// The system prompt with `model`'s notes added, or `None` to send it as it is.
///
/// Notes go only onto zorp's own prompt. A prompt somebody wrote from scratch
/// (`ZORP_SYSTEM`, a flavor's `system_prompt`) is theirs and is left alone.
/// `ZORP_MODEL_NOTES=0` turns the notes off, so a run can be compared with and
/// without them.
pub fn with_model_notes(system: &str, model: &str) -> Option<String> {
    if std::env::var("ZORP_MODEL_NOTES").is_ok_and(|v| v.trim() == "0") {
        return None;
    }
    let notes = model_notes(model)?;
    if !system.contains(DEFAULT_SYSTEM_PROMPT) || system.contains(notes) {
        return None;
    }
    Some(system.replacen(
        DEFAULT_SYSTEM_PROMPT,
        &format!("{DEFAULT_SYSTEM_PROMPT}\n\n{notes}"),
        1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_of_the_three_models_gets_its_own_notes() {
        let nemotron = model_notes("Nemotron-Labs-Cascade-3-30B-A3B-MLX-4bit").unwrap();
        let qwen = model_notes("qwen4:latest").unwrap();
        let muse = model_notes("muse-glimmer-1.5:latest").unwrap();
        assert!(nemotron.contains("thinking short"));
        assert!(qwen.contains("run it"));
        assert!(qwen.contains("first working version"));
        assert!(muse.contains("each requirement"));
        let mistral = model_notes("mistral-5-nano-64k:latest").unwrap();
        assert!(mistral.contains("each requirement"));
        assert_eq!(model_notes("gpt-4o"), None);
        assert_eq!(model_notes("qwen3-coder:30b"), None);
        assert_eq!(reasoning_cap("qwen4:latest"), Some(64_000));
        assert_eq!(reasoning_cap("inkling-2-mini-64k:latest"), Some(80_000));
        assert_eq!(
            reasoning_cap("Nemotron-Labs-Cascade-3-30B-A3B-MLX-4bit"),
            None
        );
        assert_eq!(reasoning_cap("qwen3-coder:30b"), None);
    }

    #[test]
    fn notes_follow_zorps_prompt_and_leave_a_custom_one_alone() {
        let system =
            format!("# Persona\nTerse.\n\n{DEFAULT_SYSTEM_PROMPT}\n\n# Repository rules\nx");
        let with = with_model_notes(&system, "qwen4:latest").unwrap();
        let at = with.find(DEFAULT_SYSTEM_PROMPT).unwrap() + DEFAULT_SYSTEM_PROMPT.len();
        assert!(with[at..].starts_with("\n\nKeep each turn's thinking short"));
        assert!(with.ends_with("# Repository rules\nx"));
        // Applied once, however often the same transcript is sent.
        assert_eq!(with_model_notes(&with, "qwen4:latest"), None);
        assert_eq!(with_model_notes("You are a pirate.", "qwen4:latest"), None);
        assert_eq!(with_model_notes(&system, "gpt-4o"), None);
    }

    /// Each habit here came from a Terminal-Bench trace: a model that opened a
    /// database it was asked to recover and lost the file, models that stopped
    /// with one requirement unmet, and a reply that said "let me" and ended.
    #[test]
    fn the_prompt_asks_for_a_way_back_a_check_and_an_action() {
        let lowered = DEFAULT_SYSTEM_PROMPT.to_lowercase();
        for habit in ["keep a way back", "each requirement", "same reply"] {
            assert!(
                lowered.contains(habit),
                "the prompt lost the habit: {habit}"
            );
        }
    }

    /// The regression itself. A model told a user it was their "coding buddy"
    /// because nothing in its prompt said otherwise.
    #[test]
    fn zorp_introduces_itself_as_a_research_agent() {
        assert!(
            DEFAULT_SYSTEM_PROMPT.contains("research agent"),
            "the default prompt never says what zorp is: {DEFAULT_SYSTEM_PROMPT}"
        );
    }

    #[test]
    fn zorp_is_not_described_as_a_coding_assistant() {
        let lowered = DEFAULT_SYSTEM_PROMPT.to_lowercase();
        for wrong in ["coding assistant", "coding agent", "coding buddy"] {
            assert!(
                !lowered.contains(wrong),
                "the default prompt still positions zorp as {wrong}"
            );
        }
    }

    /// Positioning without the discipline behind it is just a noun. The
    /// prompt has to ask for the grounding, or renaming the role changes
    /// nothing about what the model does.
    #[test]
    fn the_prompt_asks_for_evidence_rather_than_only_claiming_to_be_evidence_based() {
        let lowered = DEFAULT_SYSTEM_PROMPT.to_lowercase();
        assert!(
            lowered.contains("ground"),
            "the prompt names the role but never asks the model to ground anything"
        );
        assert!(
            lowered.contains("cannot ground"),
            "the prompt never tells the model what to do when it has no evidence"
        );
    }

    /// zorp is not a research agent in the narrow academic sense, and the
    /// prompt should not let a model assume it is. See the domains section on
    /// zorp.dev: the loop does not know what domain it is in.
    #[test]
    fn the_prompt_does_not_narrow_zorp_to_code_or_to_academia() {
        assert!(
            DEFAULT_SYSTEM_PROMPT.contains("does not have to be about code"),
            "nothing tells the model the question can be non-technical"
        );
    }
}
