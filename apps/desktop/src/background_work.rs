//! What a chat left running in the background, for the bar over its composer and the Workspace's
//! Processes tab: the phones' `BackgroundActivity` (`ChatView.swift` `BackgroundWorkRow`,
//! `ChatBackgroundBar.kt`), kept for each live chat. The counting and the words are the core's
//! (`process_is_running`, `subagent_status`, `format_running_summary`, `confirmation_text`); this
//! file keeps a chat's rows, says which reads are due and when, and drops an answer to a read no
//! longer wanted. GPUI-free, so `portable/` tests it.
//!
//! When it reads, as iOS does (`HermesAppModel+Workspace.swift` `railDidReceive`,
//! `pollBackgroundProcesses`): processes and subagents 300 ms after a `terminal` or `process*`
//! tool finishes, a `process` status, the close of a known process's terminal, or a finished turn
//! while something runs; the processes again every 5 s while one runs in a chat on screen. The
//! desktop also reads once when a chat first shows (the phones wait for an event), and every 5 s
//! while the Processes tab shows a chat with anything running (Android's pane polls).

use std::{
    collections::HashSet,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use hermes_core::{
    ConfirmationKind, HermesClient, HermesError, format_running_summary,
    models::{SessionEvent, SubagentUpdate},
    process_command_line, process_is_running, subagent_status,
    workspace::{GatewayProcess, ProcessKillOutcome, ProcessStopOutcome, SubagentRoster},
};

use crate::motion;

/// How often a chat on screen reads its processes again while one runs.
pub const POLL_EVERY: Duration = Duration::from_secs(5);
/// Events come in bursts: a read they ask for waits this long after the last of them.
pub const SETTLE: Duration = Duration::from_millis(300);
/// How far the bar rises as it arrives (and sinks as it leaves), in pixels.
pub const BAR_RISE: f32 = 8.;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A new id for a read or an action; unique across chats, so an answer meant for one chat can
/// never pass for another's.
pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// What the gateway worker reads or does for one chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Work {
    /// `process.list`.
    Processes,
    /// `subagent.list`.
    Subagents,
    /// `process.kill`.
    Kill { process_id: String },
    /// `process.stop`: every process of the session, and its background delegations.
    StopAll,
    /// `subagent.interrupt`.
    Interrupt { subagent_id: String },
}

/// The gateway's answer to a `Work`.
#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Processes(Vec<GatewayProcess>),
    Subagents(SubagentRoster),
    Killed(ProcessKillOutcome),
    Stopped(ProcessStopOutcome),
    Interrupted { subagent_id: String, found: bool },
}

/// Does `work` for the chat `session` on `gateway`.
pub async fn perform(
    client: &HermesClient,
    gateway: String,
    session: String,
    profile: String,
    work: Work,
) -> Result<Done, String> {
    let profile = Some(profile);
    let error = |error: HermesError| error.to_string();
    match work {
        Work::Processes => client
            .process_list(gateway, session, profile)
            .await
            .map(Done::Processes)
            .map_err(error),
        Work::Subagents => client
            .subagent_list(gateway, session, profile)
            .await
            .map(Done::Subagents)
            .map_err(error),
        Work::Kill { process_id } => client
            .process_kill(gateway, session, profile, process_id)
            .await
            .map(Done::Killed)
            .map_err(|error| kill_error(&error)),
        Work::StopAll => client
            .process_stop_all(gateway, session, profile)
            .await
            .map(Done::Stopped)
            .map_err(error),
        Work::Interrupt { subagent_id } => client
            .subagent_interrupt(gateway, session, profile, subagent_id.clone())
            .await
            .map(|found| Done::Interrupted { subagent_id, found })
            .map_err(error),
    }
}

/// A refused or failed `process.kill`, as the phones word it.
pub fn kill_error(error: &HermesError) -> String {
    match error {
        HermesError::Refused { reason, .. } if reason == "process_not_found" => {
            "This session no longer owns that process.".into()
        }
        other => other.to_string(),
    }
}

/// What an action said, for the Processes tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Notice(String),
    Error(String),
}

impl Said {
    pub fn text(&self) -> &str {
        match self {
            Said::Notice(text) | Said::Error(text) => text,
        }
    }
}

/// A `process.kill` outcome, as the phones word it.
pub fn kill_said(outcome: &ProcessKillOutcome) -> Said {
    match outcome.status.as_str() {
        "killed" => Said::Notice("Process killed.".into()),
        "already_exited" => Said::Notice("The process had already exited.".into()),
        status => Said::Error(format!(
            "The process could not be killed: {}.",
            outcome.error.as_deref().unwrap_or(status)
        )),
    }
}

/// A `process.stop` outcome, as the phones word it.
pub fn stop_said(outcome: &ProcessStopOutcome) -> Said {
    let plural = |count: u32, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let mut parts = vec![format!(
        "Stopped {}",
        plural(outcome.killed, "process", "processes")
    )];
    if outcome.delegations > 0 {
        parts.push(format!(
            "interrupted {}",
            plural(
                outcome.delegations,
                "background delegation",
                "background delegations"
            )
        ));
    }
    Said::Notice(format!("{}.", parts.join(" and ")))
}

/// A `subagent.interrupt` outcome, as the phones word it.
pub fn interrupt_said(found: bool) -> Said {
    Said::Notice(if found {
        "Subagent stopped.".into()
    } else {
        "The subagent had already finished.".into()
    })
}

/// One delegated child, from `subagent.*` events and `subagent.list` (the phones' `SubagentRow`,
/// only what the bar and the Processes tab show).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subagent {
    pub id: String,
    pub goal: String,
    /// `queued`, `running`, `completed`, `failed` or `interrupted` (`subagent_status`).
    pub status: String,
    /// The tool it runs now.
    pub current_tool: Option<String>,
}

impl Subagent {
    pub fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "completed" | "failed" | "interrupted")
    }

    /// `goal — tool`, or the goal.
    pub fn line(&self) -> String {
        match &self.current_tool {
            Some(tool) => format!("{} — {tool}", self.goal),
            None => self.goal.clone(),
        }
    }
}

/// The phones' row id: the child's id, else its parent, task and goal.
fn subagent_id(update: &SubagentUpdate) -> String {
    update.subagent_id.clone().unwrap_or_else(|| {
        format!(
            "{}:{}:{}",
            update.parent_id.as_deref().unwrap_or("root"),
            update.task_index,
            update.goal
        )
    })
}

fn running(process: &GatewayProcess) -> bool {
    process_is_running(process.clone())
}

/// The bar over the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bar {
    /// "2 background processes · 1 subagent running".
    pub summary: String,
    /// The first of them: `$ npm run dev`, or a subagent's goal and its tool.
    pub detail: Option<String>,
}

/// Where the bar is in its arrival or departure.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Came `since` ago, still rising in.
    Arriving {
        since: Duration,
    },
    Resting,
    /// Went `since` ago, still fading out.
    Leaving {
        since: Duration,
    },
}

/// How long the bar takes to arrive or leave: `QUICK`, or with Reduce motion a fade of `REDUCED`.
pub fn bar_motion_ms(reduce: bool) -> u64 {
    if reduce {
        motion::reduced(motion::QUICK)
    } else {
        motion::QUICK
    }
}

/// The bar `delta` (0…1) of the way through arriving or `leaving`, as `(opacity, rise)`: on
/// `SPRING`, rising `BAR_RISE` px into place; with Reduce motion only fading, in place.
pub fn bar_motion(delta: f32, leaving: bool, reduce: bool) -> (f32, f32) {
    let delta = delta.clamp(0., 1.);
    if reduce {
        return (if leaving { 1. - delta } else { delta }, 0.);
    }
    let eased = motion::SPRING.at(delta);
    let shown = if leaving { 1. - eased } else { eased };
    (shown.clamp(0., 1.), BAR_RISE * (1. - shown))
}

/// Where a chat is, as its reads care.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Drawn (shown, or beside the shown chat) in the active window.
    pub on_screen: bool,
    /// The Workspace's Processes tab shows it.
    pub panel: bool,
    /// Its gateway is connected and not paused.
    pub ready: bool,
}

/// What the Processes tab draws for the shown chat.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    /// As `process.list` last listed them; `None` before an answer, or after a failed read.
    pub processes: Option<Vec<GatewayProcess>>,
    /// Subagents still working.
    pub subagents: Vec<Subagent>,
    /// A read is under way.
    pub reading: bool,
    /// The last read of the processes failed.
    pub failed: Option<String>,
    pub said: Option<Said>,
    /// "1 process · 2 agents running" (the phones' pane header), while something runs.
    pub summary: Option<String>,
}

impl Panel {
    pub fn running_processes(&self) -> u32 {
        self.processes
            .iter()
            .flatten()
            .filter(|process| running(process))
            .count() as u32
    }

    /// The core's confirmation for `work`, as the phones ask it; `None` for a read, or for a
    /// process or subagent no longer listed.
    pub fn confirmation(&self, work: &Work) -> Option<ConfirmationKind> {
        match work {
            Work::Kill { process_id } => self
                .processes
                .iter()
                .flatten()
                .find(|process| &process.process_id == process_id)
                .map(|process| ConfirmationKind::KillProcess {
                    command: process.command.clone(),
                }),
            Work::StopAll => Some(ConfirmationKind::StopAllProcesses {
                running: self.running_processes().max(1),
            }),
            Work::Interrupt { subagent_id } => self
                .subagents
                .iter()
                .find(|row| &row.id == subagent_id)
                .map(|row| ConfirmationKind::InterruptSubagent {
                    goal: row.goal.clone(),
                }),
            Work::Processes | Work::Subagents => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Presence {
    shown: Option<Bar>,
    /// The bar that went, drawn while it leaves.
    leaving: Option<Bar>,
    changed: Option<Instant>,
    /// Counts arrivals and departures, so each gets its own motion.
    turn: u64,
}

/// One chat's background work.
#[derive(Clone, Debug, Default)]
pub struct BackgroundWork {
    processes: Option<Vec<GatewayProcess>>,
    failed: Option<String>,
    subagents: Vec<Subagent>,
    /// Children that ended: a late event or roster must not bring them back.
    retired: HashSet<String>,
    /// `subagent.list` was asked once: a finished turn asks again.
    roster_asked: bool,
    /// The reads and actions under way. An answer to any other id is dropped.
    asked: Vec<(u64, Work)>,
    /// A read of both, asked for by an event or a click.
    due: Option<Instant>,
    /// When the processes were last asked for.
    last_read: Option<Instant>,
    /// Read once since the chat opened (or reopened) while on screen.
    looked: bool,
    said: Option<Said>,
    presence: Presence,
}

impl BackgroundWork {
    fn running_processes(&self) -> impl Iterator<Item = &GatewayProcess> {
        self.processes
            .iter()
            .flatten()
            .filter(|process| running(process))
    }

    fn running_subagents(&self) -> impl Iterator<Item = &Subagent> {
        self.subagents.iter().filter(|row| !row.is_terminal())
    }

    /// The bar's words, from what runs now (`None` when nothing does).
    fn words(&self) -> Option<Bar> {
        let processes = self.running_processes().count() as u32;
        let subagents = self.running_subagents().count() as u32;
        let summary = format_running_summary(
            processes,
            subagents,
            "background process".into(),
            "background processes".into(),
            "subagent".into(),
            "subagents".into(),
        )?;
        let detail = self
            .running_processes()
            .next()
            .map(|process| format!("$ {}", process_command_line(process.clone())))
            .or_else(|| self.running_subagents().next().map(Subagent::line));
        Some(Bar { summary, detail })
    }

    /// The bar as it stands; it moves only when what runs changes.
    pub fn bar(&self) -> Option<&Bar> {
        self.presence.shown.as_ref()
    }

    /// The bar to draw at `now`: the shown one (arriving or resting), or the one that went while
    /// it leaves; with the turn its motion is keyed by.
    pub fn bar_at(&self, now: Instant, reduce: bool) -> Option<(&Bar, Phase, u64)> {
        let presence = &self.presence;
        let since = presence
            .changed
            .map(|changed| now.saturating_duration_since(changed));
        let moving = since.filter(|since| *since < Duration::from_millis(bar_motion_ms(reduce)));
        match (&presence.shown, &presence.leaving, moving) {
            (Some(bar), _, Some(since)) => Some((bar, Phase::Arriving { since }, presence.turn)),
            (Some(bar), _, None) => Some((bar, Phase::Resting, presence.turn)),
            (None, Some(bar), Some(since)) => Some((bar, Phase::Leaving { since }, presence.turn)),
            (None, _, _) => None,
        }
    }

    /// Follows what runs: the bar comes or goes when that changes.
    fn settle(&mut self, now: Instant) {
        let words = self.words();
        let presence = &mut self.presence;
        match (presence.shown.is_some(), words.is_some()) {
            (false, true) => {
                presence.leaving = None;
                presence.changed = Some(now);
                presence.turn += 1;
            }
            (true, false) => {
                presence.leaving = presence.shown.take();
                presence.changed = Some(now);
                presence.turn += 1;
            }
            _ => {}
        }
        presence.shown = words;
    }

    /// The Processes tab's view of this chat.
    pub fn panel(&self) -> Panel {
        let processes = self.running_processes().count() as u32;
        let subagents: Vec<Subagent> = self.running_subagents().cloned().collect();
        Panel {
            processes: self.processes.clone(),
            summary: format_running_summary(
                processes,
                subagents.len() as u32,
                "process".into(),
                "processes".into(),
                "agent".into(),
                "agents".into(),
            ),
            subagents,
            reading: self
                .asked
                .iter()
                .any(|(_, work)| matches!(work, Work::Processes | Work::Subagents)),
            failed: self.failed.clone(),
            said: self.said.clone(),
        }
    }

    fn knows_process(&self, process_id: &str) -> bool {
        self.processes
            .iter()
            .flatten()
            .any(|process| process.process_id == process_id)
    }

    /// A session event's share. `true` when it may move the bar or the reads.
    pub fn on_event(&mut self, event: &SessionEvent, now: Instant) -> bool {
        match event {
            SessionEvent::Subagent { event_type, update } => {
                self.apply_subagent(event_type, update);
                self.settle(now);
            }
            // Only terminal and process calls start or reap background processes.
            SessionEvent::ToolComplete { name, .. }
                if name == "terminal" || name.starts_with("process") =>
            {
                self.due = Some(now + SETTLE);
            }
            // The gateway's notification poller saw a background completion or a watch match.
            SessionEvent::Status { kind, .. } if kind == "process" => {
                self.due = Some(now + SETTLE);
            }
            SessionEvent::TerminalClose { process_id } if self.knows_process(process_id) => {
                self.due = Some(now + SETTLE);
            }
            SessionEvent::MessageComplete { .. } if self.roster_asked || self.bar().is_some() => {
                self.due = Some(now + SETTLE);
            }
            _ => return false,
        }
        true
    }

    /// A live `subagent.*` event (the phones' `ActivityPane.apply`): a retired child is not made
    /// again, and a finished one stays finished.
    fn apply_subagent(&mut self, event_type: &str, update: &SubagentUpdate) {
        let id = subagent_id(update);
        if self.retired.contains(&id) {
            return;
        }
        let index = self.subagents.iter().position(|row| row.id == id);
        if index.is_some_and(|index| self.subagents[index].is_terminal()) {
            return;
        }
        let mut row = index
            .map(|index| self.subagents[index].clone())
            .unwrap_or_else(|| Subagent {
                id,
                goal: "Subagent".into(),
                status: "running".into(),
                current_tool: None,
            });
        row.status = subagent_status(update.status.clone(), event_type == "subagent.complete");
        if !update.goal.is_empty() {
            row.goal = update.goal.clone();
        }
        if let Some(tool) = update.tool_name.as_ref().filter(|tool| !tool.is_empty()) {
            row.current_tool = Some(tool.clone());
        }
        if row.is_terminal() {
            row.current_tool = None;
        }
        match index {
            Some(index) => self.subagents[index] = row,
            None => self.subagents.push(row),
        }
    }

    /// A `subagent.list` answer (the phones' `ActivityPane.reconcile`): finished rows stay and
    /// retire, live rows the roster no longer holds go, roster rows update or join.
    fn reconcile(&mut self, roster: SubagentRoster) {
        let ids: HashSet<&str> = roster
            .subagents
            .iter()
            .map(|child| child.subagent_id.as_str())
            .collect();
        for row in self.subagents.iter().filter(|row| row.is_terminal()) {
            self.retired.insert(row.id.clone());
        }
        self.subagents
            .retain(|row| row.is_terminal() || ids.contains(row.id.as_str()));
        for child in roster.subagents {
            if self.retired.contains(&child.subagent_id) {
                continue;
            }
            let status = subagent_status(Some(child.status), false);
            match self
                .subagents
                .iter_mut()
                .find(|row| row.id == child.subagent_id)
            {
                Some(row) if row.is_terminal() => {}
                Some(row) => row.status = status,
                None => self.subagents.push(Subagent {
                    id: child.subagent_id,
                    goal: if child.goal.is_empty() {
                        "Subagent".into()
                    } else {
                        child.goal
                    },
                    status,
                    current_tool: None,
                }),
            }
        }
    }

    /// The tab or the bar asked for both lists now.
    pub fn ask_now(&mut self, now: Instant) {
        self.due = Some(now);
    }

    /// The chat was read again from the gateway: what it ran may have changed unseen.
    pub fn reopened(&mut self) {
        self.looked = false;
    }

    fn reading_processes(&self) -> bool {
        self.asked.iter().any(|(_, work)| *work == Work::Processes)
    }

    /// Whether the processes are read again every `POLL_EVERY`: a process runs in a chat on
    /// screen, or anything runs in the chat the Processes tab shows.
    fn polls(&self, seen: Seen) -> bool {
        seen.ready
            && ((seen.on_screen && self.running_processes().next().is_some())
                || (seen.panel && self.bar().is_some()))
    }

    /// When something is next due: a read, or the end of the bar's departure (to draw it gone).
    pub fn next_wake(&self, now: Instant, seen: Seen) -> Option<Instant> {
        let mut wake = self.due;
        let mut at = |instant: Instant| {
            wake = Some(wake.map_or(instant, |wake| wake.min(instant)));
        };
        if seen.ready && seen.on_screen && !self.looked {
            at(now);
        }
        if self.polls(seen) && !self.reading_processes() {
            at(self.last_read.map_or(now, |read| read + POLL_EVERY));
        }
        if self.presence.shown.is_none()
            && self.presence.leaving.is_some()
            && let Some(changed) = self.presence.changed
        {
            let gone = changed + Duration::from_millis(bar_motion_ms(false));
            if gone > now {
                at(gone);
            }
        }
        wake
    }

    /// The reads due at `now`, each with the id its answer must carry. A due read that finds no
    /// connected gateway is dropped, as on the phones.
    pub fn take_reads(&mut self, now: Instant, seen: Seen) -> Vec<(u64, Work)> {
        let (mut processes, mut subagents) = (false, false);
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            processes = seen.ready;
            subagents = seen.ready;
        }
        if seen.ready && seen.on_screen && !self.looked {
            self.looked = true;
            processes = true;
            subagents = true;
        }
        if self.polls(seen)
            && !self.reading_processes()
            && self.last_read.is_none_or(|read| read + POLL_EVERY <= now)
        {
            processes = true;
            subagents |= seen.panel;
        }
        let mut reads = Vec::new();
        if subagents {
            self.roster_asked = true;
            reads.push(self.ask(Work::Subagents));
        }
        if processes {
            self.last_read = Some(now);
            reads.push(self.ask(Work::Processes));
        }
        reads
    }

    /// An action the owner confirmed, with the id its answer must carry.
    pub fn act(&mut self, work: Work) -> (u64, Work) {
        self.said = None;
        self.ask(work)
    }

    /// A read replaces the same read still under way: only the newest answer counts.
    fn ask(&mut self, work: Work) -> (u64, Work) {
        if matches!(work, Work::Processes | Work::Subagents) {
            self.asked.retain(|(_, asked)| *asked != work);
        }
        let id = next_id();
        self.asked.push((id, work.clone()));
        (id, work)
    }

    /// `id` never reached the gateway worker.
    pub fn forget(&mut self, id: u64) {
        self.asked.retain(|(asked, _)| *asked != id);
    }

    /// An answer. `false` when it was not asked for here, or was superseded: it is dropped.
    pub fn received(&mut self, id: u64, result: Result<Done, String>, now: Instant) -> bool {
        let Some(index) = self.asked.iter().position(|(asked, _)| *asked == id) else {
            return false;
        };
        let (_, work) = self.asked.remove(index);
        match (work, result) {
            (Work::Processes, Ok(Done::Processes(list))) => {
                self.processes = Some(list);
                self.failed = None;
            }
            // As on the phones: the list is unknown, so nothing shows as running.
            (Work::Processes, Err(error)) => {
                self.processes = None;
                self.failed = Some(error);
            }
            (Work::Subagents, Ok(Done::Subagents(roster))) => self.reconcile(roster),
            (Work::Kill { .. }, Ok(Done::Killed(outcome))) => {
                self.said = Some(kill_said(&outcome));
                self.due = Some(now);
            }
            (Work::StopAll, Ok(Done::Stopped(outcome))) => {
                self.said = Some(stop_said(&outcome));
                self.due = Some(now);
            }
            (Work::Interrupt { .. }, Ok(Done::Interrupted { subagent_id, found })) => {
                if found
                    && let Some(row) = self.subagents.iter_mut().find(|row| row.id == subagent_id)
                {
                    row.status = "interrupted".into();
                    row.current_tool = None;
                }
                self.said = Some(interrupt_said(found));
            }
            (Work::Kill { .. } | Work::StopAll, Err(error)) => {
                self.said = Some(Said::Error(error));
                self.due = Some(now);
            }
            (Work::Interrupt { .. }, Err(error)) => self.said = Some(Said::Error(error)),
            // A failed roster read leaves the rows as they are.
            _ => {}
        }
        self.settle(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use hermes_core::{
        confirmation_text,
        workspace::{SubagentInfo, SubagentRoster},
    };

    use super::*;

    const ON_SCREEN: Seen = Seen {
        on_screen: true,
        panel: false,
        ready: true,
    };
    const OFF_SCREEN: Seen = Seen {
        on_screen: false,
        panel: false,
        ready: true,
    };

    fn process(id: &str, command: &str, status: &str) -> GatewayProcess {
        GatewayProcess {
            process_id: id.into(),
            command: command.into(),
            status: status.into(),
            exit_code: (status != "running").then_some(0),
            started_epoch: Some(1_700_000_000.),
            exited_at: None,
            completion_reason: None,
            output_tail: String::new(),
        }
    }

    fn update(id: &str, goal: &str, status: Option<&str>, tool: Option<&str>) -> SubagentUpdate {
        SubagentUpdate {
            subagent_id: Some(id.into()),
            parent_id: None,
            delegation_id: None,
            child_session_id: None,
            goal: goal.into(),
            task_index: 0,
            task_count: 1,
            depth: None,
            model: None,
            status: status.map(Into::into),
            tool_name: tool.map(Into::into),
            tool_preview: None,
            text: None,
            summary: None,
            tool_count: None,
            duration_seconds: None,
            files_written: Vec::new(),
        }
    }

    fn subagent_event(kind: &str, update: SubagentUpdate) -> SessionEvent {
        SessionEvent::Subagent {
            event_type: kind.into(),
            update,
        }
    }

    fn tool_complete(name: &str) -> SessionEvent {
        SessionEvent::ToolComplete {
            tool_id: "t1".into(),
            name: name.into(),
            output: String::new(),
            summary: None,
            inline_diff: None,
            duration_s: None,
            todos: None,
        }
    }

    fn message_complete() -> SessionEvent {
        SessionEvent::MessageComplete {
            text: None,
            status: None,
            reasoning: None,
            error: None,
            error_surface: None, recoverable: None, failure_reason: None,
        }
    }

    fn roster(children: &[(&str, &str, &str)]) -> SubagentRoster {
        SubagentRoster {
            subagents: children
                .iter()
                .map(|(id, goal, status)| SubagentInfo {
                    subagent_id: (*id).into(),
                    parent_id: None,
                    depth: None,
                    goal: (*goal).into(),
                    delegation_id: None,
                    model: None,
                    started_at: None,
                    status: (*status).into(),
                    tool_count: None,
                    last_tool: None,
                    accepting_steer: false,
                    child_session_id: None,
                })
                .collect(),
            delegations: Vec::new(),
        }
    }

    /// Answers the processes read `work` has under way with `list`.
    fn answer_processes(work: &mut BackgroundWork, list: Vec<GatewayProcess>, now: Instant) {
        let id = work
            .asked
            .iter()
            .find(|(_, asked)| *asked == Work::Processes)
            .map(|(id, _)| *id)
            .expect("a processes read under way");
        assert!(work.received(id, Ok(Done::Processes(list)), now));
    }

    /// A chat on screen that has read `list` once at `now`.
    fn chat_with(list: Vec<GatewayProcess>, now: Instant) -> BackgroundWork {
        let mut work = BackgroundWork::default();
        let reads = work.take_reads(now, ON_SCREEN);
        assert_eq!(
            reads
                .iter()
                .map(|(_, work)| work.clone())
                .collect::<Vec<_>>(),
            vec![Work::Subagents, Work::Processes]
        );
        answer_processes(&mut work, list, now);
        work
    }

    #[test]
    fn the_bar_shows_only_while_something_runs_in_the_phones_words() {
        let now = Instant::now();
        let work = chat_with(vec![process("p0", "ls", "exited")], now);
        assert_eq!(work.bar(), None);

        let work = chat_with(
            vec![
                process("p1", "\n  npm run dev -- --port 3000\n", "running"),
                process("p0", "ls", "exited"),
            ],
            now,
        );
        assert_eq!(
            work.bar(),
            Some(&Bar {
                summary: "1 background process running".into(),
                detail: Some("$ npm run dev -- --port 3000".into()),
            })
        );

        let mut work = chat_with(
            vec![
                process("p1", "npm run dev", "running"),
                process("p2", "cargo watch", "running"),
            ],
            now,
        );
        work.on_event(
            &subagent_event(
                "subagent.start",
                update("s1", "Audit the router", None, None),
            ),
            now,
        );
        assert_eq!(
            work.bar().map(|bar| bar.summary.as_str()),
            Some("2 background processes · 1 subagent running")
        );
        assert_eq!(
            work.panel().summary.as_deref(),
            Some("2 processes · 1 agent running")
        );
    }

    #[test]
    fn subagents_count_until_they_finish_and_never_come_back() {
        let now = Instant::now();
        let mut work = BackgroundWork::default();
        assert!(work.on_event(
            &subagent_event(
                "subagent.start",
                update("s1", "Audit the router", None, None)
            ),
            now,
        ));
        assert_eq!(
            work.bar(),
            Some(&Bar {
                summary: "1 subagent running".into(),
                detail: Some("Audit the router".into()),
            })
        );
        work.on_event(
            &subagent_event(
                "subagent.tool",
                update("s1", "", Some("running"), Some("terminal")),
            ),
            now,
        );
        assert_eq!(
            work.bar().and_then(|bar| bar.detail.as_deref()),
            Some("Audit the router — terminal")
        );
        // An unknown status on completion reads as failed: a dead row never counts.
        work.on_event(
            &subagent_event("subagent.complete", update("s1", "", Some("weird"), None)),
            now,
        );
        assert_eq!(work.bar(), None);
        assert_eq!(work.subagents[0].status, "failed");

        // A late roster still listing it does not bring it back, and a late event neither.
        let id = work.ask(Work::Subagents).0;
        assert!(work.received(
            id,
            Ok(Done::Subagents(roster(&[
                ("s1", "Audit the router", "running"),
                ("s2", "Write the report", "queued"),
            ]))),
            now,
        ));
        assert_eq!(
            work.bar().map(|bar| bar.summary.as_str()),
            Some("1 subagent running")
        );
        work.on_event(
            &subagent_event("subagent.progress", update("s1", "", Some("running"), None)),
            now,
        );
        assert_eq!(
            work.bar().map(|bar| bar.summary.as_str()),
            Some("1 subagent running")
        );

        // A live row the roster no longer holds goes.
        let id = work.ask(Work::Subagents).0;
        assert!(work.received(id, Ok(Done::Subagents(roster(&[]))), now));
        assert_eq!(work.bar(), None);
    }

    #[test]
    fn terminal_and_process_tools_ask_for_both_lists_once_the_burst_settles() {
        let now = Instant::now();
        let mut work = chat_with(vec![process("p1", "npm run dev", "exited")], now);
        assert_eq!(work.next_wake(now, OFF_SCREEN), None);

        assert!(!work.on_event(&tool_complete("read_file"), now));
        assert_eq!(work.next_wake(now, OFF_SCREEN), None);

        for name in ["terminal", "process", "process_kill"] {
            assert!(work.on_event(&tool_complete(name), now), "{name}");
        }
        // Each event moves the read on: the last one plus the settle time.
        let later = now + Duration::from_millis(100);
        work.on_event(&tool_complete("terminal"), later);
        assert_eq!(work.next_wake(later, OFF_SCREEN), Some(later + SETTLE));
        assert!(work.take_reads(later, OFF_SCREEN).is_empty());
        let due = later + SETTLE;
        let reads: Vec<Work> = work
            .take_reads(due, OFF_SCREEN)
            .into_iter()
            .map(|(_, work)| work)
            .collect();
        assert_eq!(reads, vec![Work::Subagents, Work::Processes]);

        // A process status, and the close of a known process's terminal; not of an unknown one.
        let mut work = chat_with(vec![process("p1", "npm run dev", "running")], now);
        assert!(work.on_event(
            &SessionEvent::Status {
                kind: "process".into(),
                text: "p1 exited".into(),
            },
            now,
        ));
        assert!(!work.on_event(
            &SessionEvent::Status {
                kind: "thinking".into(),
                text: String::new(),
            },
            now,
        ));
        let mut fresh = BackgroundWork::default();
        assert!(!fresh.on_event(
            &SessionEvent::TerminalClose {
                process_id: "p1".into()
            },
            now,
        ));
        assert!(work.on_event(
            &SessionEvent::TerminalClose {
                process_id: "p1".into()
            },
            now,
        ));

        // A finished turn reads again only while something runs or once the roster was asked.
        assert!(!fresh.on_event(&message_complete(), now));
        assert!(work.on_event(&message_complete(), now));
    }

    #[test]
    fn a_due_read_without_a_connected_gateway_is_dropped() {
        let now = Instant::now();
        let mut work = BackgroundWork::default();
        work.on_event(&tool_complete("terminal"), now);
        let offline = Seen {
            ready: false,
            ..ON_SCREEN
        };
        assert!(work.take_reads(now + SETTLE, offline).is_empty());
        assert_eq!(work.next_wake(now + SETTLE, offline), None);
    }

    #[test]
    fn processes_are_read_again_every_five_seconds_only_while_one_runs_on_screen() {
        let now = Instant::now();
        let mut work = chat_with(vec![process("p1", "npm run dev", "running")], now);
        assert_eq!(work.next_wake(now, ON_SCREEN), Some(now + POLL_EVERY));
        // Off screen, or with the gateway down, nothing is read.
        assert_eq!(work.next_wake(now, OFF_SCREEN), None);
        let offline = Seen {
            ready: false,
            ..ON_SCREEN
        };
        assert_eq!(work.next_wake(now, offline), None);
        assert!(work.take_reads(now + POLL_EVERY, OFF_SCREEN).is_empty());

        assert!(
            work.take_reads(now + Duration::from_secs(4), ON_SCREEN)
                .is_empty()
        );
        let tick = now + POLL_EVERY;
        let reads: Vec<Work> = work
            .take_reads(tick, ON_SCREEN)
            .into_iter()
            .map(|(_, work)| work)
            .collect();
        assert_eq!(reads, vec![Work::Processes]);
        // No second read while that one is under way.
        assert_eq!(work.next_wake(tick, ON_SCREEN), None);
        assert!(work.take_reads(tick + POLL_EVERY, ON_SCREEN).is_empty());

        // It stopped: so does the polling, and the bar goes.
        answer_processes(
            &mut work,
            vec![process("p1", "npm run dev", "exited")],
            tick,
        );
        assert_eq!(work.bar(), None);
        assert_eq!(
            work.next_wake(tick, ON_SCREEN),
            Some(tick + Duration::from_millis(motion::QUICK)),
            "only the bar's departure is still to draw"
        );
        assert_eq!(
            work.next_wake(tick + Duration::from_secs(1), ON_SCREEN),
            None
        );
    }

    #[test]
    fn a_subagent_alone_polls_only_in_the_processes_tab() {
        let now = Instant::now();
        let mut work = chat_with(Vec::new(), now);
        work.on_event(
            &subagent_event("subagent.start", update("s1", "Audit", None, None)),
            now,
        );
        assert_eq!(work.next_wake(now, ON_SCREEN), None);
        let panel = Seen {
            panel: true,
            ..ON_SCREEN
        };
        assert_eq!(work.next_wake(now, panel), Some(now + POLL_EVERY));
        let reads: Vec<Work> = work
            .take_reads(now + POLL_EVERY, panel)
            .into_iter()
            .map(|(_, work)| work)
            .collect();
        assert_eq!(reads, vec![Work::Subagents, Work::Processes]);
    }

    #[test]
    fn a_chat_reads_once_when_it_first_shows_and_again_after_a_reopen() {
        let now = Instant::now();
        let mut work = BackgroundWork::default();
        assert_eq!(work.next_wake(now, OFF_SCREEN), None);
        assert_eq!(work.next_wake(now, ON_SCREEN), Some(now));
        assert_eq!(work.take_reads(now, ON_SCREEN).len(), 2);
        answer_processes(&mut work, Vec::new(), now);
        assert_eq!(work.next_wake(now, ON_SCREEN), None);
        assert!(work.take_reads(now, ON_SCREEN).is_empty());
        work.reopened();
        assert_eq!(work.take_reads(now, ON_SCREEN).len(), 2);
    }

    #[test]
    fn a_late_or_superseded_answer_is_dropped() {
        let now = Instant::now();
        let mut work = BackgroundWork::default();
        let (old, _) = work.ask(Work::Processes);
        let (new, _) = work.ask(Work::Processes);
        let running = vec![process("p1", "npm run dev", "running")];
        assert!(!work.received(old, Ok(Done::Processes(running.clone())), now));
        assert_eq!(work.bar(), None);
        assert!(work.received(new, Ok(Done::Processes(running.clone())), now));
        assert!(work.bar().is_some());
        // Once answered, the same id again is nothing.
        assert!(!work.received(new, Ok(Done::Processes(Vec::new())), now));
        assert!(work.bar().is_some());
        // An id never asked here, as from a chat closed and opened again.
        assert!(!BackgroundWork::default().received(new, Ok(Done::Processes(running)), now));
        // A read that never reached the worker no longer counts as under way.
        let (lost, _) = work.ask(Work::Processes);
        assert!(work.panel().reading);
        work.forget(lost);
        assert!(!work.panel().reading);
    }

    #[test]
    fn several_chats_keep_their_own_state() {
        let now = Instant::now();
        let mut a = BackgroundWork::default();
        let mut b = BackgroundWork::default();
        let a_reads = a.take_reads(now, ON_SCREEN);
        let b_reads = b.take_reads(now, ON_SCREEN);
        let a_processes = a_reads.last().unwrap().0;
        let b_processes = b_reads.last().unwrap().0;
        assert_ne!(a_processes, b_processes);
        // A's answer does not land on B.
        let running = vec![process("p1", "npm run dev", "running")];
        assert!(!b.received(a_processes, Ok(Done::Processes(running.clone())), now));
        assert!(a.received(a_processes, Ok(Done::Processes(running)), now));
        assert!(a.bar().is_some());
        assert_eq!(b.bar(), None);
        assert!(b.panel().reading);
        assert!(b.received(b_processes, Ok(Done::Processes(Vec::new())), now));
        assert_eq!(b.bar(), None);
        // And their timers are their own.
        assert_eq!(a.next_wake(now, ON_SCREEN), Some(now + POLL_EVERY));
        assert_eq!(b.next_wake(now, ON_SCREEN), None);
    }

    #[test]
    fn a_failed_read_shows_nothing_running_and_stops_the_polling() {
        let now = Instant::now();
        let mut work = chat_with(vec![process("p1", "npm run dev", "running")], now);
        let (id, _) = work.take_reads(now + POLL_EVERY, ON_SCREEN).remove(0);
        assert!(work.received(id, Err("not connected".into()), now + POLL_EVERY));
        assert_eq!(work.bar(), None);
        assert_eq!(work.panel().failed.as_deref(), Some("not connected"));
        assert_eq!(
            work.next_wake(now + Duration::from_secs(6), ON_SCREEN),
            None
        );
    }

    #[test]
    fn actions_say_what_the_phones_say_and_read_again() {
        let now = Instant::now();
        let mut work = chat_with(vec![process("p1", "npm run dev", "running")], now);
        let (id, sent) = work.act(Work::Kill {
            process_id: "p1".into(),
        });
        assert_eq!(
            sent,
            Work::Kill {
                process_id: "p1".into()
            }
        );
        assert!(work.received(
            id,
            Ok(Done::Killed(ProcessKillOutcome {
                status: "killed".into(),
                exit_code: Some(-9),
                error: None,
            })),
            now,
        ));
        assert_eq!(
            work.panel().said,
            Some(Said::Notice("Process killed.".into()))
        );
        assert_eq!(work.next_wake(now, OFF_SCREEN), Some(now));

        assert_eq!(
            kill_said(&ProcessKillOutcome {
                status: "already_exited".into(),
                exit_code: Some(0),
                error: None,
            }),
            Said::Notice("The process had already exited.".into())
        );
        assert_eq!(
            kill_said(&ProcessKillOutcome {
                status: "error".into(),
                exit_code: None,
                error: Some("permission denied".into()),
            }),
            Said::Error("The process could not be killed: permission denied.".into())
        );
        assert_eq!(
            kill_said(&ProcessKillOutcome {
                status: "not_found".into(),
                exit_code: None,
                error: None,
            }),
            Said::Error("The process could not be killed: not_found.".into())
        );
        assert_eq!(
            kill_error(&HermesError::Refused {
                reason: "process_not_found".into(),
                message: "no".into(),
            }),
            "This session no longer owns that process."
        );
        assert_eq!(
            stop_said(&ProcessStopOutcome {
                killed: 1,
                delegations: 0
            }),
            Said::Notice("Stopped 1 process.".into())
        );
        assert_eq!(
            stop_said(&ProcessStopOutcome {
                killed: 2,
                delegations: 1
            }),
            Said::Notice("Stopped 2 processes and interrupted 1 background delegation.".into())
        );
        assert_eq!(
            stop_said(&ProcessStopOutcome {
                killed: 0,
                delegations: 3
            }),
            Said::Notice("Stopped 0 processes and interrupted 3 background delegations.".into())
        );

        // Stopping a subagent marks it at once; nothing is read again.
        work.on_event(
            &subagent_event(
                "subagent.start",
                update("s1", "Audit", None, Some("terminal")),
            ),
            now,
        );
        let mut idle = work.clone();
        idle.due = None;
        let (id, _) = idle.act(Work::Interrupt {
            subagent_id: "s1".into(),
        });
        assert_eq!(idle.panel().said, None);
        assert!(idle.received(
            id,
            Ok(Done::Interrupted {
                subagent_id: "s1".into(),
                found: true,
            }),
            now,
        ));
        assert!(idle.panel().subagents.is_empty());
        assert_eq!(idle.panel().said, Some(interrupt_said(true)));
        assert_eq!(idle.next_wake(now, OFF_SCREEN), None);
        assert_eq!(
            interrupt_said(false),
            Said::Notice("The subagent had already finished.".into())
        );
    }

    #[test]
    fn confirmations_are_the_cores_as_the_phones_ask_them() {
        let now = Instant::now();
        let mut work = chat_with(
            vec![
                process("p1", "npm run dev", "running"),
                process("p2", "cargo watch", "running"),
                process("p0", "ls", "exited"),
            ],
            now,
        );
        work.on_event(
            &subagent_event(
                "subagent.start",
                update("s1", "Audit the router", None, None),
            ),
            now,
        );
        let panel = work.panel();
        assert_eq!(panel.running_processes(), 2);
        let kill = panel
            .confirmation(&Work::Kill {
                process_id: "p1".into(),
            })
            .unwrap();
        assert_eq!(
            kill,
            ConfirmationKind::KillProcess {
                command: "npm run dev".into()
            }
        );
        let text = confirmation_text(kill);
        assert_eq!(text.heading, "Kill “npm run dev”?");
        assert_eq!(text.confirm_label, "Kill");
        assert!(text.is_destructive);
        assert_eq!(
            confirmation_text(panel.confirmation(&Work::StopAll).unwrap()).heading,
            "Stop all 2 running processes?"
        );
        assert_eq!(
            confirmation_text(
                panel
                    .confirmation(&Work::Interrupt {
                        subagent_id: "s1".into()
                    })
                    .unwrap()
            )
            .heading,
            "Stop the subagent “Audit the router”?"
        );
        assert_eq!(
            panel.confirmation(&Work::Kill {
                process_id: "gone".into()
            }),
            None
        );
        assert_eq!(panel.confirmation(&Work::Processes), None);
        // With none running any more, Stop all still names one, as the phones do.
        assert_eq!(
            Panel::default().confirmation(&Work::StopAll),
            Some(ConfirmationKind::StopAllProcesses { running: 1 })
        );
    }

    #[test]
    fn the_bar_arrives_and_leaves_on_the_clock() {
        let now = Instant::now();
        let mut work = BackgroundWork::default();
        assert!(work.bar_at(now, false).is_none());
        work.take_reads(now, ON_SCREEN);
        answer_processes(
            &mut work,
            vec![process("p1", "npm run dev", "running")],
            now,
        );
        let (bar, phase, arrived) = work.bar_at(now, false).unwrap();
        assert_eq!(bar.summary, "1 background process running");
        assert_eq!(
            phase,
            Phase::Arriving {
                since: Duration::ZERO
            }
        );
        let rest = now + Duration::from_millis(motion::QUICK);
        assert_eq!(work.bar_at(rest, false).unwrap().1, Phase::Resting);
        // Reduce motion: a shorter fade.
        assert_eq!(
            work.bar_at(now + Duration::from_millis(motion::REDUCED), true)
                .unwrap()
                .1,
            Phase::Resting
        );

        // New words while it rests do not replay the arrival.
        let (id, _) = work.ask(Work::Processes);
        work.received(
            id,
            Ok(Done::Processes(vec![
                process("p1", "npm run dev", "running"),
                process("p2", "cargo watch", "running"),
            ])),
            rest,
        );
        let (bar, phase, turn) = work.bar_at(rest, false).unwrap();
        assert_eq!(bar.summary, "2 background processes running");
        assert_eq!((phase, turn), (Phase::Resting, arrived));

        // It leaves with its last words, then is gone.
        let (id, _) = work.ask(Work::Processes);
        work.received(id, Ok(Done::Processes(Vec::new())), rest);
        let (bar, phase, left) = work.bar_at(rest, false).unwrap();
        assert_eq!(bar.summary, "2 background processes running");
        assert_eq!(
            phase,
            Phase::Leaving {
                since: Duration::ZERO
            }
        );
        assert_ne!(left, arrived);
        assert!(
            work.bar_at(rest + Duration::from_millis(motion::QUICK), false)
                .is_none()
        );
    }

    #[test]
    fn the_bar_rises_on_the_spring_and_only_fades_with_reduce_motion() {
        assert_eq!(bar_motion(0., false, false), (0., BAR_RISE));
        assert_eq!(bar_motion(1., false, false), (1., 0.));
        assert_eq!(bar_motion(0., true, false), (1., 0.));
        assert_eq!(bar_motion(1., true, false), (0., BAR_RISE));
        let (opacity, rise) = bar_motion(0.5, false, false);
        assert!(opacity > 0.5 && rise < BAR_RISE / 2.);
        for delta in [0., 0.25, 0.5, 1.] {
            assert_eq!(bar_motion(delta, false, true), (delta, 0.));
            assert_eq!(bar_motion(delta, true, true), (1. - delta, 0.));
        }
        assert_eq!(bar_motion_ms(false), motion::QUICK);
        assert!(bar_motion_ms(true) <= 150);
    }
}
