//! The chat surface's shared rules (`core/src/design/{duration,tool_runs,chat}.rs`, rules R1–R12
//! of the chat design's README §4). The vectors are the README's and the mockup's (`chat.html`
//! `fmtDur`, `groupRuns`, `runCard`); where an app already had the rule, its own tests' vectors
//! too (Android `ToolDisplayTest`, `TimelineFollowTest`, `MessageActionsTest`).

use hermes_core::{
    approval_buttons, approval_command_folded_lines, clarify_quick_pick, format_duration, format_elapsed,
    latest_reasoning_line, media_pair_ratio, media_preview_ratio, media_preview_uses_contain,
    message_actions, notice_level, pending_prompt_bar, prompt_toast, prompt_toast_count_words,
    prompt_toast_minimised_after, prompt_toast_pill_words, prompt_toast_title, timeline_follow,
    timeline_rows, todo_item_state, todo_progress, tool_call_state, tool_run_header, ApprovalButton,
    ApprovalButtonRole, ApprovalChoiceKind, ApprovalLayout, ChatMessageAction, ChatMessageRole,
    ClarifyQuestion, DurationForm, DurationParts, DurationStyle, MessageActionsInput, NoticeLevel,
    PendingPromptBar, PendingPromptItem, PendingPromptKind, PromptToast, TimelineFollowEvent,
    TimelineFollowState, TimelinePartKind, TimelineRow, TimelineRowKind, TodoItem, TodoItemState,
    TodoListProgress, ToolCallState, ToolCallStatus, ToolRunHeader, ToolRunState, ToolRunStep,
};

// MARK: - R1 Durations

/// The words an English app writes for `parts` (the mockup's `fmtDur` / `fmtDone`).
fn words(parts: DurationParts) -> String {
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

fn duration(seconds: f64, style: DurationStyle) -> String {
    words(format_duration(seconds, style))
}

#[test]
fn durations_read_as_the_readme_says() {
    use DurationStyle::*;
    let cases = [
        (0.0, Tenths, "0.0s"),
        (0.8, Tenths, "0.8s"),
        (4.27, Tenths, "4.2s"),
        (59.99, Tenths, "59.9s"),
        (60.0, Tenths, "1m 00s"),
        (65.0, Tenths, "1m 05s"),
        (3725.0, Tenths, "1h 02m"),
        (12.7, Whole, "12s"),
        (0.04, Finished, "<0.1s"),
    ];
    for (seconds, style, expected) in cases {
        assert_eq!(duration(seconds, style), expected, "{seconds} {style:?}");
    }
}

#[test]
fn durations_round_down_and_finished_ones_never_read_zero() {
    use DurationStyle::*;
    let cases = [
        // A finished duration under a tenth, however it got there.
        (0.0, Finished, "<0.1s"),
        (0.099, Finished, "<0.1s"),
        (-3.0, Finished, "<0.1s"),
        (f64::NAN, Finished, "<0.1s"),
        (0.1, Finished, "0.1s"),
        (2.8, Finished, "2.8s"),
        (65.0, Finished, "1m 05s"),
        // Nothing negative or undefined ticks.
        (-1.0, Tenths, "0.0s"),
        (f64::NAN, Tenths, "0.0s"),
        (f64::NEG_INFINITY, Whole, "0s"),
        // Down, never up, at every boundary.
        (59.95, Tenths, "59.9s"),
        (59.99, Whole, "59s"),
        (60.0, Whole, "1m 00s"),
        (3599.99, Tenths, "59m 59s"),
        (3600.0, Tenths, "1h 00m"),
        (3659.0, Finished, "1h 00m"),
        (2.0 * 86_400.0 + 61.0, Tenths, "48h 01m"),
        (0.4, Whole, "0s"),
    ];
    for (seconds, style, expected) in cases {
        assert_eq!(duration(seconds, style), expected, "{seconds} {style:?}");
    }
    // Every tenth of the first minute reads as itself.
    for tenths in 0..600u32 {
        let parts = format_duration(f64::from(tenths) / 10.0, Tenths);
        assert_eq!((parts.seconds * 10 + parts.tenths.unwrap(), parts.form), (tenths, DurationForm::Seconds));
    }
}

#[test]
fn durations_tick_as_the_header_does_under_an_hour() {
    // The header's `format_elapsed` and R1 agree wherever both apply.
    for hundredths in (0..360_000u32).step_by(7) {
        let seconds = f64::from(hundredths) / 100.0;
        let (elapsed, parts) = (format_elapsed(seconds), format_duration(seconds, DurationStyle::Tenths));
        if elapsed.minutes == 0 {
            assert_eq!((parts.seconds as u64, parts.tenths), (elapsed.whole_seconds, Some(elapsed.tenths)), "{seconds}");
        } else {
            assert_eq!((parts.minutes as u64, parts.seconds), (elapsed.minutes, elapsed.seconds_of_minute), "{seconds}");
        }
    }
}

// MARK: - R2 Tool runs

use TimelinePartKind::{Other, Thought, ToolCall};

fn single(first: u32, tool_calls: u32) -> TimelineRow {
    TimelineRow { kind: TimelineRowKind::Single, first, count: 1, tool_calls }
}

fn run(first: u32, count: u32, tool_calls: u32) -> TimelineRow {
    TimelineRow { kind: TimelineRowKind::ToolRun, first, count, tool_calls }
}

#[test]
fn consecutive_calls_are_one_run_with_the_thoughts_between_them() {
    // The mockup's turn: the question, a thought, seven calls with thoughts between some, the reply.
    let parts = vec![Other, Thought, ToolCall, ToolCall, Thought, ToolCall, ToolCall, ToolCall, Thought, ToolCall, ToolCall, Other];
    assert_eq!(timeline_rows(parts), vec![single(0, 0), single(1, 0), run(2, 9, 7), single(11, 0)]);
}

#[test]
fn thoughts_before_or_after_a_run_stay_rows() {
    assert_eq!(
        timeline_rows(vec![Thought, ToolCall, ToolCall, Thought, Thought, Other]),
        vec![single(0, 0), run(1, 2, 2), single(3, 0), single(4, 0), single(5, 0)]
    );
    // At the end of the thread too (a turn still thinking after its last call).
    assert_eq!(timeline_rows(vec![ToolCall, ToolCall, Thought]), vec![run(0, 2, 2), single(2, 0)]);
    // Once another call follows, that thought is a step.
    assert_eq!(timeline_rows(vec![ToolCall, ToolCall, Thought, ToolCall]), vec![run(0, 4, 3)]);
}

#[test]
fn a_run_of_one_is_that_calls_own_card() {
    assert_eq!(timeline_rows(vec![ToolCall, Thought, Other]), vec![single(0, 1), single(1, 0), single(2, 0)]);
    assert_eq!(timeline_rows(vec![Thought, ToolCall, Thought]), vec![single(0, 0), single(1, 1), single(2, 0)]);
    assert_eq!(timeline_rows(vec![ToolCall, Other, ToolCall]), vec![single(0, 1), single(1, 0), single(2, 1)]);
    assert_eq!(timeline_rows(vec![]), vec![]);
}

#[test]
fn rows_cover_every_part_once_and_runs_are_as_long_as_they_can_be() {
    let kinds = [ToolCall, Thought, Other];
    for length in 0..=7u32 {
        for code in 0..3u32.pow(length) {
            let parts: Vec<_> = (0..length).map(|i| kinds[(code / 3u32.pow(i) % 3) as usize]).collect();
            let rows = timeline_rows(parts.clone());
            let mut next = 0;
            for row in &rows {
                assert_eq!(row.first, next, "{parts:?}: in order, no gaps");
                let span = &parts[row.first as usize..(row.first + row.count) as usize];
                let calls = span.iter().filter(|p| **p == ToolCall).count() as u32;
                assert_eq!(row.tool_calls, calls, "{parts:?}");
                match row.kind {
                    TimelineRowKind::Single => assert_eq!(row.count, 1),
                    TimelineRowKind::ToolRun => {
                        assert!(calls >= 2, "{parts:?}");
                        assert!(span.first() == Some(&ToolCall) && span.last() == Some(&ToolCall), "{parts:?}");
                        assert!(!span.contains(&Other), "{parts:?}");
                    }
                }
                next += row.count;
            }
            assert_eq!(next, length, "{parts:?}: every part");
            // Maximal: past a call's row, only thoughts may come before the next row with a call,
            // and that next row is never a call reached through thoughts alone.
            for (index, row) in rows.iter().enumerate() {
                if row.tool_calls == 0 {
                    continue;
                }
                let following = rows[index + 1..].iter().find(|r| parts[r.first as usize] != Thought);
                assert!(following.map_or(true, |r| parts[r.first as usize] == Other), "{parts:?}: {rows:?}");
            }
        }
    }
}

// MARK: - R3 / R4 Run header and call state

#[test]
fn a_calls_state_comes_from_its_status_and_presentation() {
    use ToolCallStatus::*;
    let cases = [
        (Running, None, None, ToolCallState::Running),
        (Completed, Some(0), None, ToolCallState::Done),
        (Completed, None, None, ToolCallState::Done),
        (Completed, Some(1), None, ToolCallState::Failed),
        (Completed, Some(-9), None, ToolCallState::Failed),
        (Completed, None, Some("The tool reported a failure."), ToolCallState::Failed),
        (Completed, Some(0), Some("  "), ToolCallState::Done),
        (Interrupted, Some(1), Some("killed"), ToolCallState::Stopped),
        (Interrupted, None, None, ToolCallState::Stopped),
    ];
    for (status, exit, error, expected) in cases {
        assert_eq!(tool_call_state(status, exit, error.map(str::to_owned)), expected, "{status:?} {exit:?} {error:?}");
    }
}

fn step(state: ToolCallState, seconds: Option<f64>) -> ToolRunStep {
    ToolRunStep { state, duration_seconds: seconds, percent: None }
}

#[test]
fn a_running_run_names_its_newest_running_call() {
    use ToolCallState::*;
    let mut calls = vec![step(Done, Some(0.8)), step(Running, None), step(Done, Some(1.2)), step(Running, None)];
    let header = tool_run_header(calls.clone(), false);
    assert_eq!(
        header,
        ToolRunHeader { state: ToolRunState::Running, lead: 3, steps: 4, failed: 0, total_seconds: Some(2.0), percent: None }
    );
    // The lead's progress replaces the time; another call's does not.
    calls[1].percent = Some(10.0);
    assert_eq!(tool_run_header(calls.clone(), false).percent, None);
    calls[3].percent = Some(42.4);
    assert_eq!(tool_run_header(calls.clone(), false).percent, Some(42.4));
    calls[3].percent = Some(140.0);
    assert_eq!(tool_run_header(calls, false).percent, Some(100.0));
}

#[test]
fn a_run_stays_live_while_its_turn_works_past_it() {
    use ToolCallState::*;
    let calls = vec![step(Done, Some(0.8)), step(Failed, Some(3.0))];
    let live = tool_run_header(calls.clone(), true);
    assert_eq!((live.state, live.lead, live.percent), (ToolRunState::Running, 1, None));
    assert_eq!(tool_run_header(calls, false).state, ToolRunState::Failed);
}

#[test]
fn a_run_is_running_then_stopped_then_failed_then_done() {
    use ToolCallState::*;
    let header = |calls: Vec<ToolRunStep>| tool_run_header(calls, false);
    assert_eq!(header(vec![step(Failed, Some(1.0)), step(Stopped, Some(4.2)), step(Running, None)]).state, ToolRunState::Running);
    let stopped = header(vec![step(Failed, Some(1.0)), step(Stopped, Some(4.2)), step(Done, Some(0.1))]);
    assert_eq!((stopped.state, stopped.failed, stopped.lead), (ToolRunState::Stopped, 1, 2));
    let failed = header(vec![step(Done, Some(0.8)), step(Failed, Some(3.0)), step(Failed, None)]);
    assert_eq!((failed.state, failed.failed, failed.total_seconds), (ToolRunState::Failed, 2, Some(3.8)));
    let done = header(vec![step(Done, Some(0.75)), step(Done, Some(1.25)), step(Done, Some(0.5))]);
    assert_eq!((done.state, done.steps, done.total_seconds), (ToolRunState::Done, 3, Some(2.5)));
}

#[test]
fn a_runs_total_counts_only_what_was_measured() {
    use ToolCallState::*;
    // History keeps no times: no total, never "0.0s".
    assert_eq!(tool_run_header(vec![step(Done, None), step(Done, None)], false).total_seconds, None);
    assert_eq!(tool_run_header(vec![step(Done, Some(2.0)), step(Done, None), step(Done, Some(f64::NAN))], false).total_seconds, Some(2.0));
    assert_eq!(tool_run_header(vec![step(Done, Some(-1.0)), step(Done, Some(1.5))], false).total_seconds, Some(1.5));
    let empty = tool_run_header(vec![], false);
    assert_eq!((empty.state, empty.steps, empty.lead, empty.total_seconds), (ToolRunState::Done, 0, 0, None));
}

// MARK: - R5 Folding and following

#[test]
fn the_reasoning_shows_its_latest_line() {
    assert_eq!(latest_reasoning_line("First, read it.\n  Then compare.  \n\n".into()), "Then compare.");
    assert_eq!(latest_reasoning_line("\n \n".into()), "");
    assert_eq!(latest_reasoning_line("".into()), "");
    assert_eq!(latest_reasoning_line("a\r\nb\r\n".into()), "b");
    assert_eq!(latest_reasoning_line("one\rtwo".into()), "two");
    // Only the tail is read: a long last line is its end.
    assert_eq!(latest_reasoning_line(format!("x\n{}", "y".repeat(1_000))), "y".repeat(400));
    assert_eq!(latest_reasoning_line(format!("x\n{}", "é".repeat(1_000))), "é".repeat(400));
    assert_eq!(latest_reasoning_line(format!("Short line\n{}", " ".repeat(500))), "");
}

#[test]
fn an_approval_command_folds_after_four_lines() {
    assert_eq!(approval_command_folded_lines(), 4);
}

#[test]
fn reading_back_lets_go_and_only_the_reader_takes_the_thread_down_again() {
    use TimelineFollowEvent::*;
    let following = TimelineFollowState::default();
    assert_eq!(following, TimelineFollowState { following: true, unseen_rows: false });
    let scrolled = |toward_earlier, at_end| ReaderScrolled { toward_earlier, at_end };
    // Any scroll back lets go, even near the end (Android `TimelineFollowTest`).
    assert!(!timeline_follow(following, scrolled(true, true)).following);
    assert!(!timeline_follow(following, scrolled(true, false)).following);
    let away = timeline_follow(following, scrolled(true, false));
    assert!(!timeline_follow(away, scrolled(false, false)).following);
    assert!(timeline_follow(following, scrolled(false, false)).following);
    // New rows never move the reader; they mark it.
    let unseen = timeline_follow(away, RowsAdded);
    assert_eq!(unseen, TimelineFollowState { following: false, unseen_rows: true });
    assert_eq!(timeline_follow(unseen, RowsAdded), unseen);
    assert_eq!(timeline_follow(following, RowsAdded), following);
    assert_eq!(timeline_follow(unseen, scrolled(true, false)), unseen);
    // Back at the end, the button or the pill, the owner's own message: following again.
    for event in [scrolled(false, true), JumpedToLatest, OwnMessageAdded] {
        assert_eq!(timeline_follow(unseen, event), following, "{event:?}");
    }
}

// MARK: - R6 To-dos

fn todo(content: &str, status: &str) -> TodoItem {
    TodoItem { id: content.into(), content: content.into(), status: status.into() }
}

#[test]
fn to_dos_count_what_is_done_and_name_what_is_in_progress() {
    let list = vec![todo("Read", "completed"), todo("Scan", "completed"), todo("Compare", "in_progress"), todo("Fix", "pending")];
    assert_eq!(todo_progress(list), TodoListProgress { done: 2, total: 4, current: Some(2) });
    // Cancelled is closed, not done; with nothing in progress there is no current item.
    let list = vec![todo("Read", "cancelled"), todo("Scan", "completed"), todo("Fix", "pending"), todo("Ship", "in_progress"), todo("Tell", "in_progress")];
    assert_eq!(todo_progress(list), TodoListProgress { done: 1, total: 5, current: Some(3) });
    assert_eq!(todo_progress(vec![todo("Read", "pending")]), TodoListProgress { done: 0, total: 1, current: None });
    assert_eq!(todo_progress(vec![]), TodoListProgress { done: 0, total: 0, current: None });
    let states: Vec<_> = ["pending", "in_progress", "completed", "cancelled", "blocked", ""].map(|s| todo_item_state(s.into())).into();
    use TodoItemState::*;
    assert_eq!(states, vec![Pending, InProgress, Completed, Cancelled, Pending, Pending]);
}

// MARK: - R7 Message actions

fn message(role: ChatMessageRole) -> MessageActionsInput {
    MessageActionsInput { role, has_text: true, stored: true, newest_reply: false, idle: true, connected: true }
}

#[test]
fn messages_offer_copy_rewind_retry_and_branch_when_they_apply() {
    use ChatMessageAction::*;
    use ChatMessageRole::*;
    assert_eq!(message_actions(message(User)), vec![Copy, Rewind, Branch]);
    assert_eq!(message_actions(message(Assistant)), vec![Copy, Branch]);
    let newest = MessageActionsInput { newest_reply: true, ..message(Assistant) };
    assert_eq!(message_actions(newest), vec![Copy, Retry, Branch]);
    // A reply streamed here has no row id until the chat reloads: Retry still works, Branch waits.
    assert_eq!(message_actions(MessageActionsInput { stored: false, ..newest }), vec![Copy, Retry]);
    assert_eq!(message_actions(MessageActionsInput { stored: false, ..message(User) }), vec![Copy]);
    // A turn running, an edit in flight, a cached copy, or no connection: Copy only.
    for busy in [MessageActionsInput { idle: false, ..newest }, MessageActionsInput { connected: false, ..newest }] {
        assert_eq!(message_actions(busy), vec![Copy]);
    }
    assert_eq!(message_actions(MessageActionsInput { idle: false, ..message(User) }), vec![Copy]);
    // Retry is for a reply; nothing to copy without text.
    assert_eq!(message_actions(MessageActionsInput { newest_reply: true, ..message(User) }), vec![Copy, Rewind, Branch]);
    assert_eq!(message_actions(MessageActionsInput { has_text: false, ..message(User) }), vec![Rewind, Branch]);
    assert_eq!(message_actions(MessageActionsInput { has_text: false, idle: false, ..newest }), vec![]);
}

// MARK: - R8 Approval buttons

fn button(choice: &str, kind: ApprovalChoiceKind, role: ApprovalButtonRole) -> ApprovalButton {
    ApprovalButton { choice: choice.into(), kind, role }
}

fn words_of(choices: &[&str]) -> Vec<String> {
    choices.iter().map(|c| (*c).to_owned()).collect()
}

#[test]
fn approvals_put_reject_first_and_allow_once_as_the_primary() {
    use ApprovalButtonRole::*;
    use ApprovalChoiceKind::*;
    let all = words_of(&["once", "session", "always", "deny"]);
    assert_eq!(
        approval_buttons(all.clone(), ApprovalLayout::Row),
        vec![
            button("deny", Deny, Destructive),
            button("always", Always, Secondary),
            button("session", Session, Secondary),
            button("once", Once, Primary),
        ]
    );
    assert_eq!(
        approval_buttons(all, ApprovalLayout::Grid),
        vec![
            button("deny", Deny, Destructive),
            button("once", Once, Primary),
            button("session", Session, Secondary),
            button("always", Always, Secondary),
        ]
    );
    // Only what the gateway offers (its default is once + deny), in the layout's order.
    assert_eq!(
        approval_buttons(words_of(&["deny", "once"]), ApprovalLayout::Row),
        vec![button("deny", Deny, Destructive), button("once", Once, Primary)]
    );
    // Without once, the gateway's first allow is the primary.
    assert_eq!(
        approval_buttons(words_of(&["always", "session", "deny"]), ApprovalLayout::Grid),
        vec![button("deny", Deny, Destructive), button("session", Session, Secondary), button("always", Always, Primary)]
    );
    // Words outside the contract and repeats are left out.
    assert_eq!(
        approval_buttons(words_of(&["once", "maybe", "once", "Deny"]), ApprovalLayout::Row),
        vec![button("once", Once, Primary)]
    );
    assert_eq!(approval_buttons(vec![], ApprovalLayout::Grid), vec![]);
}

// MARK: - R9 Pending-prompt bar

fn prompt(kind: PendingPromptKind, in_view: bool) -> PendingPromptItem {
    PendingPromptItem { kind, in_view }
}

#[test]
fn the_pending_bar_brings_back_a_hidden_secure_prompt_first_then_the_first_prompt_out_of_view() {
    use PendingPromptKind::*;
    let bar = |kind, target, count| Some(PendingPromptBar { kind, target, count });
    assert_eq!(pending_prompt_bar(vec![]), None);
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, true)]), None);
    // The first prompt decides: on screen, no bar even with a later one off it.
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, true), prompt(Clarify, false)]), None);
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, false), prompt(Clarify, true)]), bar(Approval, 0, 2));
    assert_eq!(pending_prompt_bar(vec![prompt(Clarify, false)]), bar(Clarify, 0, 1));
    // A hidden sudo or secret entry comes first, wherever it is and whatever is on screen.
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, true), prompt(Sudo, false)]), bar(Sudo, 1, 2));
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, false), prompt(Clarify, false), prompt(Secret, false)]), bar(Secret, 2, 3));
    // Its entry open, it is in front of the reader: the thread's order decides again.
    assert_eq!(pending_prompt_bar(vec![prompt(Approval, false), prompt(Sudo, true)]), bar(Approval, 0, 2));
    assert_eq!(pending_prompt_bar(vec![prompt(Sudo, true), prompt(Approval, false)]), None);
}

#[test]
fn the_prompt_toast_picks_oldest_first_and_formats_count_and_pill_words() {
    use PendingPromptKind::*;
    assert_eq!(prompt_toast(vec![], false), None);
    assert_eq!(prompt_toast(vec![], true), None);

    let single = prompt_toast(vec![Approval], false).expect("single approval");
    assert_eq!(single, PromptToast { kind: Approval, target: 0, count: 1, minimised: false });
    assert_eq!(prompt_toast_count_words(single), None);
    assert_eq!(prompt_toast_pill_words(single), "Approval needed");

    let three = prompt_toast(vec![Clarify, Approval, Sudo], false).expect("three waiting");
    assert_eq!(three, PromptToast { kind: Clarify, target: 0, count: 3, minimised: false });
    assert_eq!(prompt_toast_count_words(three), Some("1 of 3".into()));
    assert_eq!(prompt_toast_pill_words(three), "3 waiting for you");

    let sudo_min = prompt_toast(vec![Sudo], true).expect("minimised sudo");
    assert_eq!(sudo_min, PromptToast { kind: Sudo, target: 0, count: 1, minimised: true });
    assert_eq!(prompt_toast_count_words(sudo_min), None);
    assert_eq!(prompt_toast_pill_words(sudo_min), "Password requested");

    let two_min = prompt_toast(vec![Secret, Clarify], true).expect("minimised pair");
    assert_eq!(two_min, PromptToast { kind: Secret, target: 0, count: 2, minimised: true });
    assert_eq!(prompt_toast_count_words(two_min), Some("1 of 2".into()));
    assert_eq!(prompt_toast_pill_words(two_min), "2 waiting for you");

    assert_eq!(prompt_toast_title(Approval), "Approval needed");
    assert_eq!(prompt_toast_title(Clarify), "Hermes asked a question");
    assert_eq!(prompt_toast_title(Sudo), "Password requested");
    assert_eq!(prompt_toast_title(Secret), "Credential requested");
}

#[test]
fn a_new_prompt_expands_a_minimised_toast_while_answering_keeps_it_minimised() {
    let cases = [
        (1, 2, true, false),
        (2, 1, true, true),
        (2, 2, true, true),
        (0, 1, true, false),
        (3, 3, false, false),
    ];
    for (previous, count, minimised, expected) in cases {
        assert_eq!(
            prompt_toast_minimised_after(previous, count, minimised),
            expected,
            "previous={previous} count={count} minimised={minimised}"
        );
    }
}

// MARK: - R11 Clarify

fn question(choices: &[&str], multi_select: bool) -> ClarifyQuestion {
    ClarifyQuestion { qid: "q".into(), question: "Which channel?".into(), choices: words_of(choices), multi_select }
}

#[test]
fn one_single_choice_question_with_nothing_saved_is_a_quick_pick() {
    assert!(clarify_quick_pick(vec![question(&["Channel 1", "Channel 6"], false)], false));
    assert!(!clarify_quick_pick(vec![question(&["Channel 1", "Channel 6"], false)], true), "a saved answer");
    assert!(!clarify_quick_pick(vec![question(&["Channel 1", "Channel 6"], true)], false), "multi-select");
    assert!(!clarify_quick_pick(vec![question(&[], false)], false), "free text");
    assert!(!clarify_quick_pick(vec![question(&["a"], false), question(&["b"], false)], false), "a batch");
    assert!(!clarify_quick_pick(vec![], false));
}

// MARK: - R12 Notices

#[test]
fn a_notices_level_comes_from_the_gateways_word() {
    use NoticeLevel::*;
    let cases = [
        ("error", Error),
        ("ERR", Error),
        (" Warning ", Warning),
        ("warn", Warning),
        ("info", Info),
        ("notice", Info),
        ("agent.print", Info),
        ("review.summary", ReviewSummary),
        ("", Info),
    ];
    for (level, expected) in cases {
        assert_eq!(notice_level(level.into()), expected, "{level:?}");
    }
}

// MARK: - Media preview geometry

#[test]
fn media_preview_ratio_preserves_wide_screenshots_and_caps_extremes() {
    let r1 = media_preview_ratio(1335., 835.);
    assert!((r1 - 1335. / 835.).abs() < 1e-9, "1335x835 must not be cropped: {r1}");
    let r2 = media_preview_ratio(1335., 610.);
    assert!((r2 - 1335. / 610.).abs() < 1e-9, "1335x610 must not be cropped: {r2}");

    assert_eq!(media_preview_ratio(824., 1830.), 0.8);
    assert_eq!(media_preview_ratio(200., 200.), 1.0);
    assert_eq!(media_preview_ratio(4000., 500.), 2.4);

    for (w, h) in [(0., 100.), (100., 0.), (-10., 100.), (100., -10.), (f64::NAN, 100.), (100., f64::INFINITY)] {
        assert_eq!(media_preview_ratio(w, h), 1.0, "invalid ({w}, {h}) -> 1.0");
    }
}

#[test]
fn media_pair_ratio_keeps_landscapes_landscape_talls_portrait_and_mixed_bounded() {
    // Two wide screenshots stay landscape and never collapse to 0.8 portrait.
    let wide_pair = media_pair_ratio(1335., 835., 1335., 610.);
    let expected_wide = (1335. / 835. + 1335. / 610.) * 0.5;
    assert!((wide_pair - expected_wide).abs() < 1e-9, "wide pair: {wide_pair}");
    assert!(wide_pair > 1.5 && wide_pair <= 2.4);
    assert_ne!(wide_pair, 0.8);

    // Two tall phone screenshots stay 4:5 (0.8).
    assert_eq!(media_pair_ratio(824., 1830., 900., 1950.), 0.8);

    // Mixed tall + wide pair is bounded between 0.8 and 2.4.
    let mixed = media_pair_ratio(824., 1830., 1335., 610.);
    assert!(mixed > 0.8 && mixed < 2.4, "mixed pair bounded: {mixed}");
    assert!((mixed - (0.8 + 1335. / 610.) * 0.5).abs() < 1e-9);

    // Wide tile in a mixed pair switches to Contain so it never loses a large part of its width.
    assert!(media_preview_uses_contain(1335., 610., mixed));
    assert!(!media_preview_uses_contain(824., 1830., mixed));

    // Ultra-wide single image clamped at 2.4 uses Contain; normal wide/tall/square do not.
    assert!(media_preview_uses_contain(4000., 500., media_preview_ratio(4000., 500.)));
    assert!(!media_preview_uses_contain(1335., 835., media_preview_ratio(1335., 835.)));
    assert!(!media_preview_uses_contain(1335., 610., media_preview_ratio(1335., 610.)));
    assert!(!media_preview_uses_contain(824., 1830., media_preview_ratio(824., 1830.)));
    assert!(!media_preview_uses_contain(200., 200., media_preview_ratio(200., 200.)));
    assert!(!media_preview_uses_contain(0., 100., 1.0));
}
