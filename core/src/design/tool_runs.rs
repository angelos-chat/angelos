//! Tool calls in a chat's thread (rules R2–R4): which parts draw as one run card, what state a
//! call is in, and what a run's folded header shows. Pure; each app passes what its timeline
//! holds, in order, and draws the result in its own words.

/// One part of a chat's timeline, as the run grouping sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TimelinePartKind {
    /// A tool call.
    ToolCall,
    /// Reasoning with no reply text and no files of its own.
    Thought,
    /// Anything else (a message, a reply, a prompt card, a notice): it ends a run.
    Other,
}

/// What a row of the thread is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TimelineRowKind {
    /// One part drawn as itself; a lone call is its own card.
    Single,
    /// Two or more consecutive calls, and the thoughts between them, as one card whose steps
    /// are those parts in order.
    ToolRun,
}

/// One row of the thread: the parts `first ..< first + count` of the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TimelineRow {
    pub kind: TimelineRowKind,
    /// Index of the row's first part in the input.
    pub first: u32,
    /// Parts in the row: 1 for `Single`; a run's calls and the thoughts between them.
    pub count: u32,
    /// Calls in the row: at least 2 for a run ("N steps"), 1 for a lone call, else 0.
    pub tool_calls: u32,
}

/// The thread's rows for its parts, in order (R2): two or more consecutive calls are one run;
/// a thought between two calls of a run is one of its steps; a thought before a run's first
/// call or after its last stays a row of its own (it joins the run once another call follows);
/// a run of one call is that call's own card. Apps pass only the parts they draw, so a part
/// that is not shown never splits a run.
#[uniffi::export]
pub fn timeline_rows(parts: Vec<TimelinePartKind>) -> Vec<TimelineRow> {
    let mut rows = Vec::new();
    // The open run: its first call, its latest call, how many calls.
    let mut run: Option<(usize, usize, u32)> = None;
    for (index, part) in parts.iter().enumerate() {
        match part {
            TimelinePartKind::ToolCall => match &mut run {
                Some((_, latest, calls)) => {
                    *latest = index;
                    *calls += 1;
                }
                None => run = Some((index, index, 1)),
            },
            // Held: a step only if another call follows.
            TimelinePartKind::Thought if run.is_some() => {}
            _ => {
                close_run(&mut rows, run.take(), index);
                rows.push(single(index, 0));
            }
        }
    }
    close_run(&mut rows, run, parts.len());
    rows
}

fn single(index: usize, tool_calls: u32) -> TimelineRow {
    TimelineRow {
        kind: TimelineRowKind::Single,
        first: index as u32,
        count: 1,
        tool_calls,
    }
}

/// The open run's row, then the thoughts held after its latest call (up to `end`) as rows.
fn close_run(rows: &mut Vec<TimelineRow>, run: Option<(usize, usize, u32)>, end: usize) {
    let Some((first, latest, calls)) = run else {
        return;
    };
    rows.push(if calls == 1 {
        single(first, 1)
    } else {
        TimelineRow {
            kind: TimelineRowKind::ToolRun,
            first: first as u32,
            count: (latest - first + 1) as u32,
            tool_calls: calls,
        }
    });
    rows.extend((latest + 1..end).map(|index| single(index, 0)));
}

/// Where a call is, as the app's timeline records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ToolCallStatus {
    Running,
    /// It finished (well or not).
    Completed,
    /// The owner stopped the turn before it finished.
    Interrupted,
}

/// What a call's card shows (R4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ToolCallState {
    /// A pulsing dot and the live time (or the percent).
    Running,
    /// ✓ and the duration.
    Done,
    /// The WARNING triangle, `exit N` when there is a code, and the duration.
    Failed,
    /// MUTED stop square, "Stopped" and the duration; no tint.
    Stopped,
}

/// A call's state from its status and its presentation (`tool_presentation`'s `exit_code` and
/// `error_text`): a finished call failed when it reported an error or a non-zero exit code.
#[uniffi::export]
pub fn tool_call_state(
    status: ToolCallStatus,
    exit_code: Option<i64>,
    error_text: Option<String>,
) -> ToolCallState {
    match status {
        ToolCallStatus::Running => ToolCallState::Running,
        ToolCallStatus::Interrupted => ToolCallState::Stopped,
        ToolCallStatus::Completed => {
            let error = error_text.is_some_and(|text| !text.trim().is_empty());
            if error || exit_code.is_some_and(|code| code != 0) {
                ToolCallState::Failed
            } else {
                ToolCallState::Done
            }
        }
    }
}

/// One call of a run, as its header needs it.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ToolRunStep {
    pub state: ToolCallState,
    /// Seconds the call took; none while it runs or when nothing measured it (history).
    #[uniffi(default = None)]
    pub duration_seconds: Option<f64>,
    /// Its progress while it runs (`tool.progress`), 0–100.
    #[uniffi(default = None)]
    pub percent: Option<f64>,
}

/// A run's state, by precedence: running › stopped › failed › done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ToolRunState {
    /// A live dot and the time since the run's first call began, or `percent`.
    Running,
    /// MUTED stop square and "Stopped".
    Stopped,
    /// WARNING triangle, "`failed` failed" and `total_seconds`.
    Failed,
    /// ✓ and `total_seconds`.
    Done,
}

/// What a run's header shows (R3), folded or not: the lead call's glyph and title (folded, under
/// it, the lead's progress message while it runs, else its command or preview), "`steps` steps",
/// then the state.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ToolRunHeader {
    pub state: ToolRunState,
    /// The call the header names (an index among the run's calls): the newest running one,
    /// else the last.
    pub lead: u32,
    /// Calls in the run.
    pub steps: u32,
    /// Calls that failed.
    pub failed: u32,
    /// The sum of the calls' known durations (R1 `Finished`); none when no call has one.
    pub total_seconds: Option<f64>,
    /// Running, while the lead call runs and reports progress: its percent, shown instead of the
    /// time.
    pub percent: Option<f64>,
}

/// The header of a run whose calls are `calls`, in order. `ends_running_turn`: the run is the
/// last row of a turn that is still running, so it stays live while the model works past it.
#[uniffi::export]
pub fn tool_run_header(calls: Vec<ToolRunStep>, ends_running_turn: bool) -> ToolRunHeader {
    let count = |state| calls.iter().filter(|call| call.state == state).count() as u32;
    let lead = calls
        .iter()
        .rposition(|call| call.state == ToolCallState::Running)
        .unwrap_or(calls.len().saturating_sub(1));
    let failed = count(ToolCallState::Failed);
    let running = count(ToolCallState::Running) > 0 || ends_running_turn;
    let state = if running {
        ToolRunState::Running
    } else if count(ToolCallState::Stopped) > 0 {
        ToolRunState::Stopped
    } else if failed > 0 {
        ToolRunState::Failed
    } else {
        ToolRunState::Done
    };
    let known: Vec<f64> = calls
        .iter()
        .filter_map(|call| call.duration_seconds)
        .filter(|seconds| seconds.is_finite())
        .map(|seconds| seconds.max(0.0))
        .collect();
    let percent = calls
        .get(lead)
        .filter(|call| running && call.state == ToolCallState::Running)
        .and_then(|call| call.percent)
        .filter(|p| p.is_finite())
        .map(|p| p.clamp(0.0, 100.0));
    ToolRunHeader {
        state,
        lead: lead as u32,
        steps: calls.len() as u32,
        failed,
        total_seconds: (!known.is_empty()).then(|| known.iter().sum()),
        percent,
    }
}
