//! The optional run deadline. `ZORP_DEADLINE_SECS` gives the run a time
//! limit in seconds, counted from the first time anything asks, which is
//! when the first `Context` is built, close to process start. Unset means no
//! deadline, and nothing below changes a run. See `docs/DECISIONS.md`
//! (2026-12-23).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Time kept back from a clamped command, so the model still has a turn to
/// act on what the command printed.
pub const MARGIN: Duration = Duration::from_secs(20);

/// The longest a model may ask one command to run for. Above this the value
/// is almost always milliseconds (30000 for 30 seconds).
pub const MAX_COMMAND: Duration = Duration::from_secs(600);

/// The run's total limit and the instant it ends, read once per process so
/// every agent in an ensemble shares one clock.
pub fn run_deadline() -> Option<(u64, Instant)> {
    static DEADLINE: OnceLock<Option<(u64, Instant)>> = OnceLock::new();
    *DEADLINE.get_or_init(|| {
        parse(std::env::var("ZORP_DEADLINE_SECS").ok().as_deref())
            .map(|secs| (secs, Instant::now() + Duration::from_secs(secs)))
    })
}

fn parse(value: Option<&str>) -> Option<u64> {
    value?.trim().parse().ok().filter(|secs| *secs > 0)
}

/// The system prompt line. It names the total, never the time left, so the
/// prompt stays the same all run and its cached prefix holds.
pub fn prompt_line(total_secs: u64) -> String {
    format!(
        "Time limit: this whole task must finish within {} minutes of wall-clock time, \
         and the run is stopped when it runs out. Each tool result ends with the time \
         left. Keep every command well inside it, prefer short commands, and leave time \
         to check your work.",
        total_secs.div_ceil(60)
    )
}

/// The note on the end of each tool result.
pub fn left_note(left: Duration) -> String {
    let secs = left.as_secs();
    if secs == 0 {
        "[time left: none; stop and give your answer now]".to_string()
    } else if secs < 120 {
        format!("[time left: {secs}s]")
    } else {
        format!("[time left: {}m]", secs / 60)
    }
}

/// The timeout a command really gets, and a note for the model when that is
/// not what it asked for. `asked` is the call's own `timeout_secs`, `default`
/// what it gets without one, `left` the run's remaining time if it has a
/// deadline.
pub fn command_timeout(
    asked: Option<Duration>,
    default: Duration,
    left: Option<Duration>,
) -> (Option<Duration>, Option<&'static str>) {
    let mut timeout = asked;
    let mut note = None;
    if asked.is_some_and(|t| t > MAX_COMMAND) {
        timeout = Some(MAX_COMMAND);
        note = Some("note: timeout_secs is in seconds; clamped to 600.");
    }
    if let Some(left) = left {
        let budget = left.saturating_sub(MARGIN).max(Duration::from_secs(1));
        if timeout.unwrap_or(default) > budget {
            timeout = Some(budget);
            note = Some("note: timeout cut to fit the time left in this task.");
        }
    }
    (timeout, note)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULT: Duration = Duration::from_secs(120);

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn parse_takes_positive_whole_seconds_only() {
        assert_eq!(parse(Some(" 870 ")), Some(870));
        assert_eq!(parse(Some("0")), None);
        assert_eq!(parse(Some("15m")), None);
        assert_eq!(parse(None), None);
    }

    #[test]
    fn notes_read_in_minutes_then_seconds() {
        assert_eq!(left_note(secs(9 * 60 + 59)), "[time left: 9m]");
        assert_eq!(left_note(secs(90)), "[time left: 90s]");
        assert!(left_note(Duration::ZERO).contains("give your answer now"));
        assert!(prompt_line(870).contains("within 15 minutes"));
    }

    #[test]
    fn no_deadline_and_a_sane_timeout_change_nothing() {
        assert_eq!(command_timeout(None, DEFAULT, None), (None, None));
        assert_eq!(
            command_timeout(Some(secs(300)), DEFAULT, None),
            (Some(secs(300)), None)
        );
    }

    #[test]
    fn milliseconds_are_clamped_to_600_and_said() {
        let (t, note) = command_timeout(Some(secs(30000)), DEFAULT, None);
        assert_eq!(t, Some(MAX_COMMAND));
        assert!(note.unwrap().contains("in seconds; clamped to 600"));
    }

    #[test]
    fn the_deadline_cuts_asked_and_default_timeouts() {
        let (t, note) = command_timeout(Some(secs(600)), DEFAULT, Some(secs(300)));
        assert_eq!(t, Some(secs(280)));
        assert!(note.unwrap().contains("time left"));
        // The 120 s default is cut too when less than that is left.
        let (t, _) = command_timeout(None, DEFAULT, Some(secs(60)));
        assert_eq!(t, Some(secs(40)));
        // With time to spare nothing is said.
        assert_eq!(
            command_timeout(None, DEFAULT, Some(secs(3600))),
            (None, None)
        );
        // Out of time still runs for a second rather than not at all.
        assert_eq!(
            command_timeout(None, DEFAULT, Some(Duration::ZERO)).0,
            Some(secs(1))
        );
    }
}
