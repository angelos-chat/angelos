//! The open chat's words and small choices around the core's chat rules (chat sketch README §2,
//! rules R1–R12): how a duration reads, a tool call's and a run's state line, the thinking row, a
//! notice's glyph, the pending-prompt bar, the to-dos and queue cards and a message's actions.
//! What to show is the core's (`hermes_core::design`); the words are these. GPUI-free, so
//! `portable/` tests it on any machine; the views in `transcript.rs` and `window/` draw it.

use std::time::Duration;

use hermes_core::design::{
    ChatMessageAction, ChatMessageRole, DurationForm, DurationStyle, MessageActionsInput,
    NoticeLevel, PendingPromptKind, TimelinePartKind, TimelineRow, TimelineRowKind,
    TodoListProgress, ToolCallState, ToolCallStatus, ToolRunHeader, ToolRunState, format_duration,
    message_actions, timeline_rows, tool_call_state,
};
use hermes_core::models::PendingSubmission;
use hermes_core::tool_presentation::ToolKind;

// MARK: - R1 Durations

/// `seconds` as every time in a chat reads (R1): `4.2s`, `1m 05s`, `1h 02m`; `12s` for a
/// process; a finished time under a tenth is `<0.1s`, never `0.0s`.
pub fn duration(seconds: f64, style: DurationStyle) -> String {
    let parts = format_duration(seconds, style);
    match parts.form {
        DurationForm::Seconds => match parts.tenths {
            Some(tenths) => format!("{}.{tenths}s", parts.seconds),
            None => format!("{}s", parts.seconds),
        },
        DurationForm::Minutes => format!("{}m {:02}s", parts.minutes, parts.seconds),
        DurationForm::Hours => format!("{}h {:02}m", parts.hours, parts.minutes),
        DurationForm::UnderTenth => "<0.1s".into(),
    }
}

/// A time still running (Thinking, a running call, a run since it began).
pub fn running_for(elapsed: Duration) -> String {
    duration(elapsed.as_secs_f64(), DurationStyle::Tenths)
}

// MARK: - Reasoning

/// What a reasoning row's header says: "Thinking" while it streams (the seconds sit beside it),
/// "Thought for 2.8s" once done after a measured time, "Thought" when it came from history.
pub fn thought_label(streaming: bool, took: Option<Duration>) -> String {
    match (streaming, took) {
        (true, _) => "Thinking".into(),
        (false, Some(took)) => format!(
            "Thought for {}",
            duration(took.as_secs_f64(), DurationStyle::Finished)
        ),
        (false, None) => "Thought".into(),
    }
}

// MARK: - R2–R4 Tool calls and runs

/// The kind of a row of the thread, as the run grouping sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Tool,
    Thought,
    Other,
}

/// Which row of the thread each part belongs to (R2), so a run draws once, on its first part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grouping {
    /// For each part, the first part of its row.
    head: Vec<usize>,
    /// For each part that starts a run, how many parts the run spans; 0 otherwise.
    span: Vec<usize>,
}

impl Grouping {
    pub fn new(parts: &[Part]) -> Self {
        let kinds = parts
            .iter()
            .map(|part| match part {
                Part::Tool => TimelinePartKind::ToolCall,
                Part::Thought => TimelinePartKind::Thought,
                Part::Other => TimelinePartKind::Other,
            })
            .collect();
        let mut grouping = Self {
            head: (0..parts.len()).collect(),
            span: vec![0; parts.len()],
        };
        for TimelineRow {
            kind, first, count, ..
        } in timeline_rows(kinds)
        {
            if kind != TimelineRowKind::ToolRun {
                continue;
            }
            let (first, count) = (first as usize, count as usize);
            grouping.span[first] = count;
            for part in first..first + count {
                grouping.head[part] = first;
            }
        }
        grouping
    }

    /// The part whose row draws `part`: itself, or the first part of the run it is a step of.
    pub fn head(&self, part: usize) -> usize {
        self.head.get(part).copied().unwrap_or(part)
    }

    /// The parts of the run that starts at `part`, or `None` when no run starts there.
    pub fn run(&self, part: usize) -> Option<std::ops::Range<usize>> {
        let span = *self.span.get(part)?;
        (span > 0).then(|| part..part + span)
    }

    /// A step of a run other than its first: its row is drawn by the run.
    pub fn is_inside_run(&self, part: usize) -> bool {
        self.head(part) != part
    }

    /// The first part whose row differs between `self` and `other` (they cover the same parts up
    /// to the shorter one's length): what must be measured again.
    pub fn first_change(&self, other: &Self) -> Option<usize> {
        let shared = self.head.len().min(other.head.len());
        (0..shared)
            .find(|&part| self.head[part] != other.head[part] || self.span[part] != other.span[part])
            .map(|part| self.head(part).min(other.head(part)))
            .or_else(|| (self.head.len() != other.head.len()).then_some(shared))
    }
}

/// A call's state (R4): `stopped` when the owner stopped the turn before it finished.
pub fn call_state(
    running: bool,
    stopped: bool,
    exit_code: Option<i64>,
    error_text: Option<&str>,
) -> ToolCallState {
    let status = if stopped {
        ToolCallStatus::Interrupted
    } else if running {
        ToolCallStatus::Running
    } else {
        ToolCallStatus::Completed
    };
    tool_call_state(status, exit_code, error_text.map(str::to_owned))
}

/// What a call's header says beside its mark: running, the live time (or "42%"); done, how long
/// it took; failed, "exit 1 · 3.0s"; stopped, "Stopped · 4.2s".
pub fn call_status(
    state: ToolCallState,
    exit_code: Option<i64>,
    took: Option<f64>,
    elapsed: Option<Duration>,
    percent: Option<f64>,
) -> String {
    let took = took
        .filter(|seconds| seconds.is_finite())
        .map(|seconds| duration(seconds, DurationStyle::Finished));
    let join = |first: String, took: Option<String>| match took {
        Some(took) => format!("{first} · {took}"),
        None => first,
    };
    match state {
        ToolCallState::Running => match percent.filter(|p| p.is_finite()) {
            Some(percent) => format!("{:.0}%", percent.clamp(0., 100.)),
            None => elapsed.map(running_for).unwrap_or_default(),
        },
        ToolCallState::Done => took.unwrap_or_default(),
        ToolCallState::Failed => match (exit_code.filter(|code| *code != 0), took) {
            (Some(code), took) => join(format!("exit {code}"), took),
            (None, Some(took)) => took,
            (None, None) => "Failed".into(),
        },
        ToolCallState::Stopped => join("Stopped".into(), took),
    }
}

/// What a run's header says beside its mark (R3): running, the time since its first call began
/// (or the lead call's "42%"); stopped; "1 failed · 12.4s"; done, the total.
pub fn run_status(header: &ToolRunHeader, since_start: Option<Duration>) -> String {
    let total = header
        .total_seconds
        .map(|seconds| duration(seconds, DurationStyle::Finished));
    match header.state {
        ToolRunState::Running => match header.percent {
            Some(percent) => format!("{percent:.0}%"),
            None => since_start.map(running_for).unwrap_or_default(),
        },
        ToolRunState::Stopped => "Stopped".into(),
        ToolRunState::Failed => match total {
            Some(total) => format!("{} failed · {total}", header.failed),
            None => format!("{} failed", header.failed),
        },
        ToolRunState::Done => total.unwrap_or_default(),
    }
}

/// The tag on a run's header.
pub fn steps_tag(steps: u32) -> String {
    format!("{steps} steps")
}

/// The glyph a call's header leads with: `>_` for a command, `</>` for code, a file for file
/// tools, a fork for delegation, a checklist for to-dos, a wrench for anything else.
pub fn tool_glyph(kind: ToolKind, name: &str) -> &'static str {
    match kind {
        ToolKind::Shell => "terminal",
        ToolKind::Code => "code",
        ToolKind::Generic => match name {
            "todo" | "todo_write" | "todos" => "list-checks",
            "delegate_task" | "delegate" | "subagent" => "git-fork",
            name if name.contains("file") || name == "patch" || name == "read" || name == "write" => {
                "file"
            }
            _ => "wrench",
        },
    }
}

/// The label of a call's result block: a delegation brings back its subagent's result.
pub fn output_label(name: &str) -> &'static str {
    if tool_glyph(ToolKind::Generic, name) == "git-fork" {
        "Result"
    } else {
        "Output"
    }
}

// MARK: - R7 Message actions

/// The actions a message offers (R7), in the order they show.
pub fn actions(
    mine: bool,
    has_text: bool,
    stored: bool,
    newest_reply: bool,
    idle: bool,
    connected: bool,
) -> Vec<ChatMessageAction> {
    message_actions(MessageActionsInput {
        role: if mine {
            ChatMessageRole::User
        } else {
            ChatMessageRole::Assistant
        },
        has_text,
        stored,
        newest_reply,
        idle,
        connected,
    })
}

/// The words of a message action (hover rows, the reply's row, the right-click menu).
pub fn action_label(action: ChatMessageAction) -> &'static str {
    match action {
        ChatMessageAction::Copy => "Copy",
        ChatMessageAction::Rewind => "Rewind to here…",
        ChatMessageAction::Retry => "Retry",
        ChatMessageAction::Branch => "Branch from here",
    }
}

/// The reply's own row says Branch for short; the menu and the tooltip say it in full.
pub fn action_short_label(action: ChatMessageAction) -> &'static str {
    match action {
        ChatMessageAction::Branch => "Branch",
        action => action_label(action),
    }
}

pub fn action_glyph(action: ChatMessageAction) -> &'static str {
    match action {
        ChatMessageAction::Copy => "copy",
        ChatMessageAction::Rewind => "undo-2",
        ChatMessageAction::Retry => "rotate-ccw",
        ChatMessageAction::Branch => "git-branch",
    }
}

/// What Retry sends: the existing slash command, so the gateway does what it always did.
pub const RETRY_COMMAND: &str = "/retry";

// MARK: - R9 Prompt toast glyph

pub fn pending_glyph(kind: PendingPromptKind) -> &'static str {
    match kind {
        PendingPromptKind::Approval => "shield",
        PendingPromptKind::Clarify => "circle-help",
        PendingPromptKind::Sudo | PendingPromptKind::Secret => "lock-keyhole",
    }
}

// MARK: - R11 Clarify

/// The line under "Hermes needs more information".
pub fn clarify_subtitle(questions: usize, quick_pick: bool) -> String {
    match (questions, quick_pick) {
        (1, true) => "1 question · a choice answers it".into(),
        (1, false) => "1 question".into(),
        (count, _) => format!("{count} questions"),
    }
}

// MARK: - R12 Notices

/// A notice's glyph: MUTED ⓘ, WARNING △, DANGER octagon, MUTED stop square.
pub fn notice_glyph(level: NoticeLevel) -> &'static str {
    match level {
        NoticeLevel::ReviewSummary => "sparkles",
        NoticeLevel::Info => "info",
        NoticeLevel::Warning => "triangle-alert",
        NoticeLevel::Error => "octagon-alert",
        NoticeLevel::Stopped => "stop",
    }
}

/// The notice the thread keeps when the owner stops a turn.
pub const STOPPED_NOTICE: &str = "Stopped";

/// What a stopped call's details say in place of its output.
pub const STOPPED_DETAIL: &str = "Stopped by you before it finished. No output was kept.";

// MARK: - R6 To-dos and the queue

/// The to-dos card's title: "To-dos 2/4".
pub fn todo_title(progress: &TodoListProgress) -> String {
    format!("To-dos {}/{}", progress.done, progress.total)
}

/// Only a newly started admission without an input id can be waiting for the local
/// submission receipt. Core will report it by admission id if it belongs to a peer.
pub fn deferred_prompts<'a>(
    sending: bool,
    previous: &'a [PendingSubmission],
    pending: &'a [PendingSubmission],
) -> impl Iterator<Item = &'a str> {
    pending.iter().filter_map(move |row| {
        (sending
            && row.status == "started"
            && row.input_id.is_none()
            && !row.text.trim().is_empty()
            && !previous
                .iter()
                .any(|old| old.admission_id == row.admission_id && old.status == "started"))
        .then_some(row.admission_id.as_str())
    })
}

/// The queue card's title: "1 queued".
pub fn queue_title(count: usize) -> String {
    format!("{count} queued")
}

// MARK: - The empty chat

/// The empty chat's greeting (README §2 "Empty"): "Good evening," over the owner's first name,
/// for the local `hour` (0–23). Without a name, the greeting alone.
pub fn greeting(hour: u32, full_name: &str) -> (String, Option<String>) {
    let part = match hour {
        5..=11 => "Good morning",
        12..=17 => "Good afternoon",
        _ => "Good evening",
    };
    match full_name.split_whitespace().next() {
        Some(first) => (format!("{part},"), Some(first.to_owned())),
        None => (part.to_owned(), None),
    }
}

/// The line under the greeting.
pub const EMPTY_ASK: &str = "What should we look at?";

/// Where the first message goes.
pub fn empty_facts(profile: &str) -> String {
    format!("Your first message starts a chat on the \u{201c}{profile}\u{201d} profile.")
}

/// The local hour at `epoch_seconds`, in a zone `offset_seconds` from UTC.
pub fn local_hour(epoch_seconds: i64, offset_seconds: i64) -> u32 {
    ((epoch_seconds + offset_seconds).rem_euclid(86_400) / 3_600) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::design::{TodoListProgress, ToolRunStep, tool_run_header};

    #[test]
    fn only_a_new_start_with_uncertain_ownership_needs_a_place() {
        let row = |id: &str, status: &str| PendingSubmission {
            admission_id: id.into(),
            status: status.into(),
            text: "same words".into(),
            input_id: None,
            controls: Vec::new(),
        };
        let previous = [row("first", "started"), row("next", "queued")];
        let pending = [
            row("first", "started"),
            row("next", "started"),
            row("later", "queued"),
            PendingSubmission {
                input_id: Some("known".into()),
                ..row("known", "started")
            },
            PendingSubmission {
                text: String::new(),
                ..row("hidden", "started")
            },
        ];
        assert_eq!(
            deferred_prompts(true, &previous, &pending).collect::<Vec<_>>(),
            ["next"]
        );
        assert_eq!(deferred_prompts(false, &previous, &pending).count(), 0);
        assert_eq!(deferred_prompts(true, &pending, &pending).count(), 0);
    }

    #[test]
    fn durations_read_as_rule_r1() {
        let finished = |s| duration(s, DurationStyle::Finished);
        let tenths = |s| duration(s, DurationStyle::Tenths);
        assert_eq!(tenths(0.), "0.0s");
        assert_eq!(tenths(0.8), "0.8s");
        assert_eq!(tenths(4.27), "4.2s");
        assert_eq!(tenths(59.99), "59.9s");
        assert_eq!(tenths(60.), "1m 00s");
        assert_eq!(tenths(65.), "1m 05s");
        assert_eq!(tenths(3725.), "1h 02m");
        assert_eq!(duration(12.7, DurationStyle::Whole), "12s");
        assert_eq!(finished(0.04), "<0.1s");
        assert_eq!(finished(0.8), "0.8s");
        // A timer never shows a tenth that has not passed yet.
        assert_eq!(running_for(Duration::from_millis(4290)), "4.2s");
    }

    #[test]
    fn the_thinking_row_counts_then_says_how_long_it_thought() {
        assert_eq!(thought_label(true, None), "Thinking");
        assert_eq!(thought_label(true, Some(Duration::from_secs(3))), "Thinking");
        assert_eq!(
            thought_label(false, Some(Duration::from_millis(2830))),
            "Thought for 2.8s"
        );
        assert_eq!(
            thought_label(false, Some(Duration::from_millis(40))),
            "Thought for <0.1s"
        );
        assert_eq!(
            thought_label(false, Some(Duration::from_secs(65))),
            "Thought for 1m 05s"
        );
        assert_eq!(thought_label(false, None), "Thought");
    }

    #[test]
    fn consecutive_calls_draw_as_one_run_on_their_first_part() {
        use Part::*;
        // A thought, two calls with a thought between, a reply, one call, a held thought.
        let parts = [Thought, Tool, Thought, Tool, Other, Tool, Thought];
        let grouping = Grouping::new(&parts);
        assert_eq!(grouping.run(1), Some(1..4));
        assert!(!grouping.is_inside_run(0), "a leading thought stays a row");
        assert!(grouping.is_inside_run(2) && grouping.is_inside_run(3));
        assert_eq!(grouping.head(3), 1);
        assert_eq!(grouping.run(5), None, "a run of one is its own card");
        assert!(!grouping.is_inside_run(6), "a trailing thought stays a row");

        // Another call after the held thought: it joins, and the run starts where the card was.
        let grown = Grouping::new(&[Thought, Tool, Thought, Tool, Other, Tool, Thought, Tool]);
        assert_eq!(grown.run(5), Some(5..8));
        assert_eq!(grouping.first_change(&grown), Some(5));
        assert_eq!(grown.first_change(&grown.clone()), None);
        // Only a new row at the end.
        let longer = Grouping::new(&[Thought, Tool, Thought, Tool, Other, Tool, Thought, Other]);
        assert_eq!(grouping.first_change(&longer), Some(7));
    }

    #[test]
    fn a_call_reads_its_state_and_time() {
        let state = call_state(false, false, Some(1), None);
        assert_eq!(state, ToolCallState::Failed);
        assert_eq!(
            call_status(state, Some(1), Some(3.04), None, None),
            "exit 1 · 3.0s"
        );
        let state = call_state(false, false, None, Some("mesh-node-2 did not answer."));
        assert_eq!(call_status(state, None, Some(3.), None, None), "3.0s");
        assert_eq!(call_status(state, None, None, None, None), "Failed");
        let state = call_state(true, false, None, None);
        assert_eq!(state, ToolCallState::Running);
        assert_eq!(
            call_status(state, None, None, Some(Duration::from_millis(6150)), None),
            "6.1s"
        );
        assert_eq!(call_status(state, None, None, None, Some(41.6)), "42%");
        let stopped = call_state(true, true, None, None);
        assert_eq!(stopped, ToolCallState::Stopped);
        assert_eq!(
            call_status(stopped, None, Some(4.2), None, None),
            "Stopped · 4.2s"
        );
        assert_eq!(call_status(stopped, None, None, None, None), "Stopped");
        let done = call_state(false, false, Some(0), None);
        assert_eq!(call_status(done, Some(0), Some(0.8), None, None), "0.8s");
        assert_eq!(call_status(done, None, Some(0.01), None, None), "<0.1s");
    }

    #[test]
    fn a_run_reads_its_state_steps_and_total() {
        let step = |state, seconds| ToolRunStep {
            state,
            duration_seconds: seconds,
            percent: None,
        };
        use ToolCallState::*;
        let done = tool_run_header(vec![step(Done, Some(0.8)), step(Done, Some(1.2))], false);
        assert_eq!(run_status(&done, None), "2.0s");
        assert_eq!(steps_tag(done.steps), "2 steps");
        let failed = tool_run_header(
            vec![step(Done, Some(0.8)), step(Failed, Some(3.0)), step(Done, Some(0.1))],
            false,
        );
        assert_eq!(run_status(&failed, None), "1 failed · 3.9s");
        let running = tool_run_header(vec![step(Done, Some(0.8)), step(Running, None)], false);
        assert_eq!(
            run_status(&running, Some(Duration::from_millis(12_340))),
            "12.3s"
        );
        let stopped = tool_run_header(vec![step(Done, Some(0.8)), step(Stopped, None)], false);
        assert_eq!(run_status(&stopped, None), "Stopped");
    }

    #[test]
    fn tools_lead_with_their_kinds_glyph() {
        assert_eq!(tool_glyph(ToolKind::Shell, "terminal"), "terminal");
        assert_eq!(tool_glyph(ToolKind::Code, "execute_code"), "code");
        assert_eq!(tool_glyph(ToolKind::Generic, "read_file"), "file");
        assert_eq!(tool_glyph(ToolKind::Generic, "delegate_task"), "git-fork");
        assert_eq!(tool_glyph(ToolKind::Generic, "todo"), "list-checks");
        assert_eq!(tool_glyph(ToolKind::Generic, "web_search"), "wrench");
        assert_eq!(output_label("delegate_task"), "Result");
        assert_eq!(output_label("terminal"), "Output");
    }

    #[test]
    fn retry_shows_under_the_newest_reply_only_while_idle() {
        use ChatMessageAction::*;
        assert_eq!(
            actions(false, true, true, true, true, true),
            [Copy, Retry, Branch]
        );
        assert_eq!(actions(false, true, true, false, true, true), [Copy, Branch]);
        // While a turn runs, or offline, only Copy.
        assert_eq!(actions(false, true, true, true, false, true), [Copy]);
        assert_eq!(actions(false, true, true, true, true, false), [Copy]);
        assert_eq!(
            actions(true, true, true, false, true, true),
            [Copy, Rewind, Branch]
        );
        // Just sent, not stored yet.
        assert_eq!(actions(true, true, false, false, true, true), [Copy]);
        assert_eq!(
            [Copy, Rewind, Retry, Branch].map(action_label),
            ["Copy", "Rewind to here…", "Retry", "Branch from here"]
        );
        assert_eq!(action_short_label(Branch), "Branch");
        assert_eq!(RETRY_COMMAND, "/retry");
    }

    #[test]
    fn prompt_toast_glyphs_match_each_kind() {
        assert_eq!(pending_glyph(PendingPromptKind::Approval), "shield");
        assert_eq!(pending_glyph(PendingPromptKind::Clarify), "circle-help");
        assert_eq!(pending_glyph(PendingPromptKind::Sudo), "lock-keyhole");
        assert_eq!(pending_glyph(PendingPromptKind::Secret), "lock-keyhole");
    }

    #[test]
    fn cards_over_the_composer_and_notices_read_the_same_everywhere() {
        let progress = TodoListProgress {
            done: 2,
            total: 4,
            current: Some(2),
        };
        assert_eq!(todo_title(&progress), "To-dos 2/4");
        assert_eq!(queue_title(1), "1 queued");
        assert_eq!(clarify_subtitle(1, true), "1 question · a choice answers it");
        assert_eq!(clarify_subtitle(3, false), "3 questions");
        assert_eq!(notice_glyph(NoticeLevel::Error), "octagon-alert");
        assert_eq!(notice_glyph(NoticeLevel::Stopped), "stop");
        assert_eq!(notice_glyph(NoticeLevel::ReviewSummary), "sparkles");
        assert_eq!(notice_glyph(NoticeLevel::Warning), "triangle-alert");
    }

    #[test]
    fn the_empty_chat_greets_by_the_local_hour_and_first_name() {
        assert_eq!(
            greeting(21, "Alex Morgan Ângström"),
            ("Good evening,".to_owned(), Some("Alex".to_owned()))
        );
        assert_eq!(greeting(9, "Ana").0, "Good morning,");
        assert_eq!(greeting(13, "Ana").0, "Good afternoon,");
        assert_eq!(greeting(2, "").0, "Good evening");
        assert_eq!(greeting(2, "  ").1, None);
        // 21:38 in Lisbon in winter (UTC), and in Berlin (UTC+1).
        assert_eq!(local_hour(1_765_489_080, 0), 21);
        assert_eq!(local_hour(1_765_489_080, 3_600), 22);
        assert_eq!(local_hour(1_765_489_080, -3_600 * 22), 23);
        assert_eq!(
            empty_facts("default"),
            "Your first message starts a chat on the \u{201c}default\u{201d} profile."
        );
        assert_eq!(EMPTY_ASK, "What should we look at?");
    }
}

pub struct MoveTarget {
    pub id: String,
    pub stored_id: Option<String>,
    pub profile: String,
    pub title: String,
}

impl MoveTarget {
    pub fn choices(
        &self,
        tree: &hermes_core::ProjectTree,
        query: &str,
    ) -> Vec<hermes_core::MoveProjectChoice> {
        let ids: Vec<String> = std::iter::once(self.id.clone())
            .chain(self.stored_id.clone())
            .collect();
        hermes_core::move_project_choices(tree.projects.clone(), ids, query.into())
    }
}

#[test]
fn move_picker_marks_the_clicked_chat_instead_of_the_active_project() {
    let target = MoveTarget {
        id: "clicked".into(),
        stored_id: None,
        profile: "ops".into(),
        title: "Test".into(),
    };
    let tree = hermes_core::ProjectTree {
        active_id: Some("work".into()),
        projects: vec![hermes_core::ProjectNode {
            id: "work".into(),
            label: "Work".into(),
            path: Some("/src/app".into()),
            color: None,
            icon: None,
            is_auto: false,
            is_no_project: false,
            session_count: 1,
            last_active: None,
            session_ids: vec!["other".into()],
        }],
    };
    let rows = target.choices(&tree, "APP");
    assert!(rows[0].current && rows[0].project.is_no_project);
    assert!(!rows[1].current);
    assert_eq!(target.choices(&tree, "missing").len(), 1);

    let stored_target = MoveTarget {
        id: "runtime".into(),
        stored_id: Some("other".into()),
        profile: "ops".into(),
        title: "Test".into(),
    };
    let rows = stored_target.choices(&tree, "APP");
    assert!(!rows[0].current && rows[1].current);
}

/// Only terminal turn errors produce a card. Ordinary gateway notices keep their level.
pub fn failure_card(event: &hermes_core::SessionEvent) -> Option<hermes_core::TurnFailure> {
    let hermes_core::SessionEvent::MessageComplete {
        text, status, error, error_surface, failure_reason, ..
    } = event else { return None };
    (status.as_deref() == Some("error") || error.is_some() || failure_reason.is_some()).then(|| {
        hermes_core::turn_failure(error.clone(), error_surface.clone(), failure_reason.clone(), text.clone())
    })
}

#[test]
fn turn_failure_reducer() {
    let event = hermes_core::SessionEvent::MessageComplete {
        text: Some("Limit resets at 19:23 (in 1h 27m). This turn did not complete.".into()),
        status: Some("error".into()),
        reasoning: None,
        error: Some("rate_limit".into()),
        error_surface: None,
        recoverable: Some(true),
        failure_reason: None,
    };
    let card = failure_card(&event).unwrap();
    assert_eq!(card.kind, hermes_core::TurnFailureKind::RateLimit);
    assert_eq!(card.title, "Usage limit reached");
    assert!(card.resets_at.is_some());
    assert!(card.actions.contains(&hermes_core::TurnFailureAction::SwitchModel));
}
