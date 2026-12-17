use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClipboardItem, ListAlignment, ListState,
    SharedString, div, prelude::*, px, relative,
};
use hermes_core::{
    MessageFile, assistant_message_files, cron_report,
    design::{
        ChatMessageAction, NoticeLevel, PendingPromptItem, PendingPromptKind, TimelineFollowEvent,
        TimelineFollowState, ToolCallState, ToolRunStep, latest_reasoning_line, timeline_follow,
        tokens,
    },
    gateway_notice,
    models::{ApprovalPrompt, ClarifyPrompt, TranscriptMessage},
    tool_presentation::{ToolPresentation, tool_presentation},
    user_message_files,
};

use crate::{
    alert_counts::OpenPromptCounter,
    approval::{Approval, Choice},
    chat_view::{self, Grouping, Part},
    clarify::{Action as ClarifyAction, Answer as ClarifyAnswer, Clarify},
    markdown,
    media_store::{MediaKey, RemoteFileAction, classify_remote, resolve_gateway_path},
    secure,
    select::{self, At},
    theme,
};

mod tool_cards;

/// A file reference carried by a transcript row.
/// `local` is populated only for files the owner attached locally in `Transcript::push_user`;
/// files parsed from remote transcript text always have `local: None`.
#[derive(Clone, Debug)]
pub struct TranscriptFile {
    pub file: MessageFile,
    pub local: Option<PathBuf>,
}

impl TranscriptFile {
    pub fn remote(file: MessageFile) -> Self {
        Self { file, local: None }
    }

    pub fn local(file: MessageFile, path: PathBuf) -> Self {
        Self {
            file,
            local: Some(path),
        }
    }
}

/// Context needed to key and classify transcript media cards safely per gateway.
#[derive(Clone, Copy)]
pub struct MediaContext<'a> {
    pub gateway: &'a str,
    pub cwd: Option<&'a str>,
}

pub enum RowAction {
    ToggleTool,
    /// Opens or closes a run of calls (its first part's row).
    ToggleRun,
    /// Opens or closes one step of a run: a call or a thought, by its own row.
    ToggleStep(usize),
    AnswerApproval(Choice, crate::approval::Target),
    Clarify(ClarifyAction),
    OpenFile(TranscriptFile),
    /// Opens a remote gateway file in the right-rail Preview pane.
    PreviewFile(TranscriptFile),
    /// A picture in the viewer, or a video in the player.
    ShowMedia(TranscriptFile),
    ExpandPictures,
    Secure(bool),
    /// Opens or closes a thought, or a gateway notice's details.
    ToggleThought,
    /// Rewind to, or branch from, a saved message (its row on the gateway).
    Rewind(i64),
    Branch(i64),
    /// Sends `/retry` (under the newest reply).
    Retry,
    SwitchModel,
    /// Shows an approval's whole command.
    ShowFullRequest,
    /// Opens the Workspace rail on Processes (a call handed to the background).
    OpenProcesses,
}

pub struct Transcript {
    pub list: ListState,
    expanded_pictures: std::collections::HashSet<usize>,
    /// Keeps one chat's text selection apart from another's.
    scope: SharedString,
    rows: Vec<Row>,
    /// Where this turn's prompt belongs if core identifies a peer after streaming starts.
    peer_at: Option<usize>,
    active_reply: Option<usize>,
    /// The reply row the turn streamed last, kept past reasoning and prompts until a tool or a
    /// sealed segment ends it: the gateway's own text of it repairs it (`reply_text`).
    turn_reply: Option<usize>,
    turn_has_text: bool,
    /// The reasoning block still being written.
    active_thought: Option<usize>,
    active_tools: Vec<usize>,
    approval_rows: HashMap<String, usize>,
    clarify_rows: HashMap<String, usize>,
    secure_rows: HashMap<String, usize>,
    /// Incremental count of open approval/clarify/secure prompts (O(1) `waiting()`).
    open_prompts: OpenPromptCounter,
    /// Hermes is working and has written nothing yet: a "Thinking" row after the last row.
    typing: bool,
    /// When that row appeared, for its seconds and for the reasoning that follows it.
    typing_since: Option<Instant>,
    /// When rows came in while the chat was open, so they ease in once and not on every
    /// scroll back. History that loads all at once is not here.
    arrived: HashMap<usize, Instant>,
    /// Which rows draw as one run of calls (rule R2): a run draws on its first part's row.
    grouping: Grouping,
    /// The owner's newest message: the turn after it is the newest.
    last_user: Option<usize>,
    /// A turn is running (the window's `streaming`): its first part carries the spinning orb.
    turn_running: bool,
    /// The chat is idle and connected, with its live history: messages offer Rewind, Retry and
    /// Branch (rule R7).
    history_actions: bool,
    /// Whether the thread follows its end and rows arrived while the reader was away (R5).
    follow: TimelineFollowState,
    /// What the agent says it is doing (`status`), shown on the Thinking row.
    status: Option<String>,
}

/// How long a row that came in still plays its arrival.
const ARRIVAL: Duration = Duration::from_millis(700);
/// Streamed replies longer than this throttle full Markdown re-parsing to keep deltas O(1).
const STREAM_REPARSE_THRESHOLD: usize = 4096;
/// Minimum interval between full Markdown re-parses while streaming a long reply.
pub const STREAM_REPARSE_INTERVAL: Duration = Duration::from_millis(40);

struct RenderedAssistant {
    parsed_len: usize,
    parsed_at: Instant,
    blocks: Vec<markdown::Block>,
    files: Vec<TranscriptFile>,
}

struct CachedToolDetail {
    label: SharedString,
    shown: SharedString,
    full: SharedString,
    spans: Vec<(Range<usize>, markdown::CodeSpanKind)>,
}

fn ensure_assistant_rendered(markdown: &str, slot: &RefCell<Option<RenderedAssistant>>) {
    if slot.borrow().is_some() {
        return;
    }
    let message = assistant_message_files(markdown.to_owned());
    let blocks = markdown::parse(&message.text);
    let files = message
        .files
        .into_iter()
        .map(TranscriptFile::remote)
        .collect();
    *slot.borrow_mut() = Some(RenderedAssistant {
        parsed_len: markdown.len(),
        parsed_at: Instant::now(),
        blocks,
        files,
    });
}

/// What a row is to the run grouping.
fn part(row: &Row) -> Part {
    match row {
        Row::Tool(_) => Part::Tool,
        Row::Thought { .. } => Part::Thought,
        _ => Part::Other,
    }
}

/// Measures a row again, and the run that draws it when it is a step of one.
fn remeasure(list: &ListState, grouping: &Grouping, index: usize) {
    list.remeasure_items(index..index + 1);
    let head = grouping.head(index);
    if head != index {
        list.remeasure_items(head..head + 1);
    }
}

enum Row {
    /// A zero-height place before a reply whose prompt may still be in flight.
    PeerSlot(Option<String>),
    User {
        text: SharedString,
        attachments: Vec<String>,
        files: Vec<TranscriptFile>,
        /// Known for messages read from the gateway; a message just sent has none yet.
        row_id: Option<i64>,
    },
    Thought {
        text: String,
        streaming: bool,
        open: bool,
        /// When the turn started thinking, for a reasoning row seen live; history has none.
        started: Option<Instant>,
        /// How long it thought, once done.
        took: Option<Duration>,
        /// When it was last opened or closed, so its words come in once and not on every draw.
        toggled: Option<Instant>,
    },
    /// A line the thread keeps: a gateway notice by its level, a turn's error, "Stopped".
    Notice {
        text: SharedString,
        level: NoticeLevel,
        failure: Option<hermes_core::TurnFailure>,
        open: bool,
    },
    /// A notice the gateway wrote to wake the agent (a background process ended, …): one line,
    /// and what followed it behind a click.
    GatewayNotice {
        title: SharedString,
        details: SharedString,
        open: bool,
    },
    Assistant {
        markdown: String,
        rendered: RefCell<Option<RenderedAssistant>>,
        row_id: Option<i64>,
        /// A cron job's report the gateway copied into this chat: the job's name.
        cron: Option<SharedString>,
        /// Streamed pieces still fading in: the byte of `markdown` where each starts, and when
        /// it came. Older ones are dropped as new ones arrive.
        fresh: Vec<(usize, Instant)>,
    },
    Tool(Box<Tool>),
    /// A `/btw` or `/bg` answer: a card with what was asked over the answer.
    SideAnswer {
        header: SharedString,
        btw: bool,
        markdown: String,
        rendered: RefCell<Option<RenderedAssistant>>,
    },
    Approval(Approval),
    Clarify(Clarify),
    Secure(secure::Card),
}

struct Tool {
    id: String,
    name: String,
    context: Option<String>,
    presentation: ToolPresentation,
    running: bool,
    /// The owner stopped the turn before it finished (R4: MUTED stop square, "Stopped").
    stopped: bool,
    /// When it began while the chat was open, for its live time; calls from history have none.
    started: Option<Instant>,
    expanded: bool,
    /// What the gateway said it is about when it began (a path, a goal): a folded run's line.
    preview: Option<String>,
    progress: Option<String>,
    percent: Option<f64>,
    summary: Option<String>,
    duration: Option<f64>,
    diff: Option<String>,
    /// When it finished while the chat was open, so its ✓ pops in once.
    finished: Option<Instant>,
    /// When it was last opened or closed, so it unfolds or folds on its spring.
    toggled: Option<Instant>,
    /// Its details' height on the last frame drawn, where unfolding heads.
    details_height: Rc<std::cell::Cell<f32>>,
    /// The run this call begins, when it begins one: open, when it was opened or closed, and its
    /// steps' height on the last frame drawn.
    run_open: bool,
    run_toggled: Option<Instant>,
    run_height: Rc<std::cell::Cell<f32>>,
    /// Pre-clipped display text, shared copy text, and semantic syntax spans cached on first
    /// expand and invalidated whenever the tool's output or diff changes.
    details_cache: RefCell<Option<Vec<CachedToolDetail>>>,
}

impl Tool {
    fn new(
        id: String,
        name: String,
        arguments: String,
        context: Option<String>,
        output: Option<String>,
        running: bool,
    ) -> Self {
        let presentation =
            tool_presentation(name.clone(), arguments, context.clone(), output, running);
        Self {
            id,
            name,
            context,
            presentation,
            running,
            stopped: false,
            started: running.then(Instant::now),
            expanded: false,
            preview: None,
            progress: None,
            percent: None,
            summary: None,
            duration: None,
            diff: None,
            finished: None,
            toggled: None,
            details_height: Rc::default(),
            run_open: false,
            run_toggled: None,
            run_height: Rc::default(),
            details_cache: RefCell::new(None),
        }
    }

    fn finish(&mut self, output: Option<String>) {
        self.running = false;
        self.presentation = tool_presentation(
            self.name.clone(),
            std::mem::take(&mut self.presentation.arguments),
            self.context.clone(),
            output,
            false,
        );
        self.details_cache.borrow_mut().take();
    }

    /// Its ✓ right now, as `(scale, opacity)`, while it pops in after finishing live.
    fn check_pop(&self, reduce: bool) -> Option<(f32, f32)> {
        crate::motion::check_pop(self.finished.map(|at| at.elapsed()), reduce)
    }

    /// Whether its details are unfolding or folding right now.
    fn unfolding(&self) -> bool {
        crate::motion::unfolding(self.toggled.map(|at| at.elapsed()))
    }

    fn set_diff(&mut self, diff: Option<String>) {
        self.diff = diff;
        self.details_cache.borrow_mut().take();
    }

    /// Its state (R4).
    fn state(&self) -> ToolCallState {
        chat_view::call_state(
            self.running,
            self.stopped,
            self.presentation.exit_code,
            self.presentation.error_text.as_deref(),
        )
    }

    /// What its run's header needs of it (R3).
    fn step(&self) -> ToolRunStep {
        ToolRunStep {
            state: self.state(),
            duration_seconds: self.duration,
            percent: self.percent.filter(|_| self.running),
        }
    }

    /// The line under a folded run while this call leads it: its progress while it runs, else
    /// its command or what it began on.
    fn folded_line(&self) -> Option<(String, bool)> {
        if self.running
            && let Some(progress) = &self.progress
        {
            return Some((progress.clone(), false));
        }
        if let Some(command) = &self.presentation.command {
            let first = command.lines().next().unwrap_or_default();
            return Some((format!("$ {first}"), true));
        }
        self.preview.clone().map(|preview| (preview, true))
    }

    /// The labelled blocks its details show, cut to fit and highlighted once.
    fn ensure_details_cached(&self) {
        if self.details_cache.borrow().is_some() {
            return;
        }
        let card = &self.presentation;
        let command = card.command.as_ref().map(|command| match card.kind {
            hermes_core::tool_presentation::ToolKind::Shell => format!("$ {command}"),
            _ => command.clone(),
        });
        let arguments = (command.is_none()
            && !card.arguments.is_empty()
            && card.arguments != "{}")
            .then(|| card.arguments.clone());
        let changes = self.diff.as_deref().map(changes_label);
        let parts = [
            (
                if card.kind == hermes_core::tool_presentation::ToolKind::Code {
                    "Code".to_owned()
                } else {
                    "Command".to_owned()
                },
                card.code_language.as_deref().unwrap_or("sh"),
                command,
            ),
            ("Arguments".into(), "arguments", arguments),
            (
                changes.unwrap_or_default(),
                "diff",
                self.diff.clone(),
            ),
            (
                chat_view::output_label(&self.name).into(),
                "output",
                card.output.clone().filter(|_| !self.stopped),
            ),
            (
                "Standard error".into(),
                "stderr",
                card.stderr.clone(),
            ),
        ];
        let cached = parts
            .into_iter()
            .filter_map(|(label, language, value): (String, &str, Option<String>)| {
                let value = value?;
                let full = SharedString::from(value.clone());
                let limit = crate::clip::TOOL_DETAIL_BYTES;
                let shown = match crate::clip::clip(&value, limit) {
                    std::borrow::Cow::Borrowed(_) => full.clone(),
                    std::borrow::Cow::Owned(cut) => SharedString::from(cut),
                };
                let spans = markdown::code_spans(language, &shown);
                Some(CachedToolDetail {
                    label: SharedString::from(label),
                    shown,
                    full,
                    spans,
                })
            })
            .collect();
        *self.details_cache.borrow_mut() = Some(cached);
    }
}

/// "Changes · path" for a diff, the path read from its `+++` line.
fn changes_label(diff: &str) -> String {
    let path = diff
        .lines()
        .find_map(|line| line.strip_prefix("+++ "))
        .map(|path| path.trim().trim_start_matches("b/"))
        .filter(|path| !path.is_empty() && *path != "/dev/null");
    match path {
        Some(path) => format!("Changes · {path}"),
        None => "Changes".into(),
    }
}

impl Transcript {
    pub fn new() -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Bottom, px(400.)),
            expanded_pictures: Default::default(),
            scope: {
                static NEXT: AtomicUsize = AtomicUsize::new(0);
                format!("chat-{}", NEXT.fetch_add(1, Ordering::Relaxed)).into()
            },
            rows: Vec::new(),
            peer_at: None,
            active_reply: None,
            turn_reply: None,
            turn_has_text: false,
            active_thought: None,
            active_tools: Vec::new(),
            approval_rows: HashMap::new(),
            clarify_rows: HashMap::new(),
            secure_rows: HashMap::new(),
            open_prompts: OpenPromptCounter::new(),
            typing: false,
            typing_since: None,
            arrived: HashMap::new(),
            grouping: Grouping::default(),
            last_user: None,
            turn_running: false,
            history_actions: false,
            follow: TimelineFollowState::default(),
            status: None,
        }
    }

    /// Whether a turn runs: its first part's orb spins.
    pub fn set_turn_running(&mut self, running: bool) {
        self.turn_running = running;
    }

    /// Whether messages offer Rewind, Retry and Branch now (R7: idle and connected).
    pub fn set_history_actions(&mut self, offered: bool) {
        self.history_actions = offered;
    }

    /// Groups the rows again after rows came or went, and measures again what that changed.
    fn regroup(&mut self) {
        let parts: Vec<Part> = self.rows.iter().map(part).collect();
        let grouping = Grouping::new(&parts);
        if let Some(first) = self.grouping.first_change(&grouping)
            && first < self.rows.len()
        {
            self.list.remeasure_items(first..self.rows.len());
        }
        self.grouping = grouping;
        self.last_user = self
            .rows
            .iter()
            .rposition(|row| matches!(row, Row::User { .. }));
    }

    // MARK: Following the end (R5)

    /// Rows arrived while the reader was away from the end: the button reads "New messages".
    pub fn unseen_rows(&self) -> bool {
        self.follow.unseen_rows
    }

    /// The reader is back at the end (a scroll, or the window drawn there).
    pub fn reader_at_end(&mut self) {
        self.follow = timeline_follow(
            self.follow,
            TimelineFollowEvent::ReaderScrolled {
                toward_earlier: false,
                at_end: true,
            },
        );
    }

    /// The scroll button or the "New messages" pill: to the newest row.
    pub fn jump_to_latest(&mut self) {
        self.list.scroll_to_end();
        self.follow = timeline_follow(self.follow, TimelineFollowEvent::JumpedToLatest);
    }

    pub fn scope(&self) -> &SharedString {
        &self.scope
    }

    /// Shows or hides the typing dots. They sit after the last row, so a row that comes in
    /// goes above them until they hide.
    pub fn set_typing(&mut self, on: bool) {
        if on == self.typing {
            return;
        }
        let end = self.rows.len();
        if on {
            self.list.splice(end..end, 1);
        } else {
            self.list.splice(end..end + 1, 0);
        }
        self.typing = on;
        self.typing_since = on.then(Instant::now);
    }

    pub fn typing(&self) -> bool {
        self.typing
    }

    pub fn has_turns(&self) -> bool {
        self.rows.iter().any(|row| {
            !matches!(
                row,
                Row::Notice { .. } | Row::GatewayNotice { .. } | Row::PeerSlot(_)
            )
        })
    }

    /// Nothing in the thread yet: a new chat.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Whether the dots belong: a turn runs and nothing of it shows yet.
    pub fn wants_typing(&self, running: bool) -> bool {
        running
            && self.waiting() == 0
            && !self.has_activity()
            && self.active_thought.is_none()
            && self.first_of_turn(self.rows.len())
    }

    pub fn ends_in_error(&self) -> bool {
        matches!(self.rows.last(), Some(Row::Notice { level: NoticeLevel::Error, .. }))
    }

    /// Prompts still waiting for the owner (O(1), maintained incrementally).
    pub fn waiting(&self) -> usize {
        self.open_prompts.count()
    }

    /// Tools currently running in the active turn.
    pub fn running_tools(&self) -> usize {
        self.active_tools.len()
    }

    pub fn load(&mut self, messages: Vec<TranscriptMessage>) {
        self.expanded_pictures.clear();
        self.peer_at = None;
        self.rows = messages.into_iter().flat_map(Row::from_history).collect();
        self.grouping = Grouping::default();
        self.follow = TimelineFollowState::default();
        self.active_thought = None;
        self.active_reply = None;
        self.turn_reply = None;
        self.turn_has_text = false;
        self.active_tools.clear();
        self.approval_rows.clear();
        self.clarify_rows.clear();
        self.secure_rows.clear();
        self.open_prompts.reset();
        self.arrived.clear();
        self.list.reset(self.rows.len() + usize::from(self.typing));
        self.regroup();
        self.list.scroll_to_end();
    }

    /// The owner's message as sent: pictures and videos they attached show as themselves, other
    /// files by name. Returns the row index so a definitely-unsent optimistic row can be removed.
    pub fn push_user(&mut self, text: String, attachments: &[std::path::PathBuf]) -> usize {
        let (files, others): (Vec<_>, Vec<_>) = attachments
            .iter()
            .partition(|path| crate::media::local(path).is_some());
        let index = self.push(Row::User {
            text: text.into(),
            attachments: others
                .into_iter()
                .map(|path| crate::attachments::name(path))
                .collect(),
            files: files
                .into_iter()
                .filter_map(|path| {
                    crate::media::local(path).map(|file| TranscriptFile::local(file, path.clone()))
                })
                .collect(),
            row_id: None,
        });
        self.follow = timeline_follow(self.follow, TimelineFollowEvent::OwnMessageAdded);
        index
    }

    /// The gateway publishes message.start before its started admissions. Core owns their
    /// identity and may defer a peer event until a concurrent local send gets its receipt.
    pub fn start_stream(&mut self) {
        self.begin_turn();
        // An optimistic send or a prompt delivered before message.start is already in place.
        if !matches!(self.previous_part(self.rows.len()), Some(Row::User { .. })) {
            self.peer_at = Some(self.rows.len());
        }
    }

    /// Only for a newly started admission without an input id during a local send. Core
    /// might identify it as a peer even after the turn ends. Never infer ownership by text.
    pub fn defer_prompt(&mut self, admission: &str) {
        let at = self.peer_at.take().unwrap_or(self.rows.len());
        let slot = Row::PeerSlot(Some(admission.to_owned()));
        if at == self.rows.len() {
            self.rows.push(slot);
            self.list.splice(at..at, 1);
            self.regroup();
        } else if matches!(self.rows.get(at), Some(Row::PeerSlot(None))) {
            self.rows[at] = slot;
        }
    }

    /// A peer's words use the same remote file references as history. Only a local send
    /// clears the reader's unseen rows and resumes following.
    pub fn peer_prompt(&mut self, admission: &str, text: String) {
        let row = Row::remote_user(text);
        let deferred = self
            .rows
            .iter()
            .rposition(|row| matches!(row, Row::PeerSlot(Some(id)) if id == admission));
        if let Some(at) = deferred.or_else(|| self.peer_at.take())
            && matches!(self.rows.get(at), Some(Row::PeerSlot(_)))
        {
            self.rows[at] = row;
            self.arrived.insert(at, Instant::now());
            self.regroup();
            // The first part of the reply now carries a turn header, and the previous
            // reply can gain its actions. No tool, selection or prompt index moves.
            self.list
                .remeasure_items(at.saturating_sub(1)..self.rows.len());
            self.rows_added();
        } else {
            self.push(row);
        }
    }

    #[cfg(test)]
    pub(crate) fn said(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter_map(|row| match row {
                Row::User { text, .. } => Some(format!("user: {text}")),
                Row::Assistant { markdown, .. } => Some(format!("assistant: {markdown}")),
                _ => None,
            })
            .collect()
    }

    /// Removes an unsaved optimistic user row at `index` (keeping all row-index tables in sync).
    pub fn remove_optimistic_user(&mut self, index: usize) -> bool {
        if !matches!(self.rows.get(index), Some(Row::User { row_id: None, .. })) {
            return false;
        }
        self.rows.remove(index);
        self.expanded_pictures = self.expanded_pictures.drain()
            .filter(|&i| i != index)
            .map(|i| if i > index { i - 1 } else { i })
            .collect();
        self.list.splice(index..index + 1, 0);
        let shift_opt = |slot: &mut Option<usize>| {
            if let Some(i) = slot {
                if *i == index {
                    *slot = None;
                } else if *i > index {
                    *i -= 1;
                }
            }
        };
        shift_opt(&mut self.peer_at);
        shift_opt(&mut self.active_reply);
        shift_opt(&mut self.turn_reply);
        shift_opt(&mut self.active_thought);
        self.active_tools.retain_mut(|i| {
            if *i == index {
                false
            } else {
                if *i > index {
                    *i -= 1;
                }
                true
            }
        });
        let shift_map = |map: &mut HashMap<String, usize>| {
            map.retain(|_, i| {
                if *i == index {
                    false
                } else {
                    if *i > index {
                        *i -= 1;
                    }
                    true
                }
            });
        };
        shift_map(&mut self.approval_rows);
        shift_map(&mut self.clarify_rows);
        shift_map(&mut self.secure_rows);
        let arrived = std::mem::take(&mut self.arrived);
        for (i, at) in arrived {
            if i < index {
                self.arrived.insert(i, at);
            } else if i > index {
                self.arrived.insert(i - 1, at);
            }
        }
        // Everything after it moved up one: group it afresh.
        self.grouping = Grouping::default();
        self.regroup();
        true
    }

    /// The pictures and videos a row carries.
    pub fn media(&self, index: usize) -> Vec<TranscriptFile> {
        match self.rows.get(index) {
            Some(Row::User { files, .. }) => files
                .iter()
                .filter(|entry| crate::media::inline(&entry.file))
                .cloned()
                .collect(),
            Some(Row::Assistant {
                markdown, rendered, ..
            }) => {
                ensure_assistant_rendered(markdown, rendered);
                rendered
                    .borrow()
                    .as_ref()
                    .map(|cached| {
                        cached
                            .files
                            .iter()
                            .filter(|entry| crate::media::inline(&entry.file))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    /// Reasoning as it arrives. The `available` channel carries a segment's whole reasoning at
    /// once, for providers that do not stream it.
    pub fn append_reasoning(&mut self, channel: &str, more: String) {
        if more.is_empty() {
            return;
        }
        if let Some(index) = self.active_thought {
            if let Row::Thought { text, .. } = &mut self.rows[index] {
                if channel == "available" {
                    *text = more;
                } else {
                    text.push_str(&more);
                }
                remeasure(&self.list, &self.grouping, index);
            }
        } else {
            self.finish_active_reply();
            // Thinking began when the "Thinking" row came, if it is still up.
            let started = self.typing_since.unwrap_or_else(Instant::now);
            self.active_thought = Some(self.push(Row::Thought {
                text: more,
                streaming: true,
                open: false,
                started: Some(started),
                took: None,
                toggled: None,
            }));
        }
    }

    fn end_thought(&mut self) {
        if let Some(index) = self.active_thought.take()
            && let Row::Thought {
                streaming,
                started,
                took,
                ..
            } = &mut self.rows[index]
        {
            *streaming = false;
            *took = started.map(|started| started.elapsed());
            remeasure(&self.list, &self.grouping, index);
        }
    }

    /// Whether the turn in progress has shown its reasoning.
    pub fn has_thought(&self) -> bool {
        self.rows
            .iter()
            .rev()
            .take_while(|row| !matches!(row, Row::User { .. }))
            .any(|row| matches!(row, Row::Thought { .. }))
    }

    pub fn expand_pictures(&mut self, index: usize) {
        self.expanded_pictures.insert(index);
        remeasure(&self.list, &self.grouping, index);
    }

    pub fn toggle_thought(&mut self, index: usize) {
        if let Some(Row::Thought { open, .. } | Row::GatewayNotice { open, .. } | Row::Notice { level: NoticeLevel::ReviewSummary, open, .. }) =
            self.rows.get_mut(index)
        {
            *open = !*open;
            if let Some(Row::Thought { toggled, .. }) = self.rows.get_mut(index) {
                *toggled = Some(Instant::now());
            }
            remeasure(&self.list, &self.grouping, index);
        }
    }

    /// Opens or closes a run of calls, by its first part's row.
    pub fn toggle_run(&mut self, index: usize) {
        if self.grouping.run(index).is_none() {
            return;
        }
        if let Some(Row::Tool(tool)) = self.rows.get_mut(index) {
            tool.run_open = !tool.run_open;
            tool.run_toggled = Some(Instant::now());
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// Opens or closes a step of a run: a call's details, or a thought's words.
    pub fn toggle_step(&mut self, index: usize) {
        match self.rows.get(index) {
            Some(Row::Tool(_)) => self.toggle_tool(index),
            Some(Row::Thought { .. }) => self.toggle_thought(index),
            _ => {}
        }
    }

    /// A `/btw` (`kind` "btw") or `/bg` answer, as a card headed by its question.
    pub fn push_side_answer(&mut self, kind: &str, question: String, answer: String) {
        self.push(Row::SideAnswer {
            header: question.trim().to_owned().into(),
            btw: kind == "btw",
            markdown: answer,
            rendered: RefCell::new(None),
        });
    }

    /// A line the thread keeps: a gateway notice, a turn's error (R12).
    pub fn push_notice(&mut self, text: String, level: NoticeLevel) {
        let text = if level == NoticeLevel::ReviewSummary {
            hermes_core::design::notices::review_summary_text(text).display
        } else {
            text.trim().to_owned()
        };
        if !text.is_empty() {
            self.push(Row::Notice {
                failure: None,
                text: text.into(),
                open: false,
                level,
            });
        }
    }

    pub fn push_failure(&mut self, card: hermes_core::TurnFailure) {
        self.push(Row::Notice {
            text: card.title.clone().into(),
            level: NoticeLevel::Error,
            failure: Some(card),
            open: false,
        });
    }

    pub fn next_reset(&self, now: i64) -> Option<i64> {
        self.rows.iter().filter_map(|row| match row {
            Row::Notice { failure: Some(card), .. } => card.resets_at.filter(|t| *t > now),
            _ => None,
        }).min()
    }

    /// The owner stopped the turn: what was running is marked stopped with the time it had run,
    /// and the thread keeps a "Stopped" notice where the turn ended.
    pub fn stop_turn(&mut self) {
        self.peer_at = None;
        self.end_thought();
        self.finish_active_reply();
        self.turn_reply = None;
        self.turn_has_text = false;
        for index in self.active_tools.drain(..) {
            if let Row::Tool(tool) = &mut self.rows[index] {
                tool.duration = tool.started.map(|started| started.elapsed().as_secs_f64());
                tool.finish(None);
                tool.stopped = true;
                remeasure(&self.list, &self.grouping, index);
            }
        }
        self.push_notice(chat_view::STOPPED_NOTICE.into(), NoticeLevel::Stopped);
    }

    pub fn has_activity(&self) -> bool {
        self.turn_has_text || !self.active_tools.is_empty()
    }

    pub fn begin_turn(&mut self) {
        self.finish_turn(None);
    }

    /// Invalidates the active assistant reply's cached Markdown if a throttled streaming tail is
    /// still unparsed. Returns `true` when the row was invalidated and needs a redraw.
    pub fn flush_throttled_reply(&mut self) -> bool {
        let Some(index) = self.active_reply else {
            return false;
        };
        if let Some(Row::Assistant {
            markdown, rendered, ..
        }) = self.rows.get_mut(index)
        {
            let stale = rendered
                .borrow()
                .as_ref()
                .is_some_and(|cached| cached.parsed_len < markdown.len());
            if stale {
                rendered.borrow_mut().take();
                self.list.remeasure_items(index..index + 1);
                return true;
            }
        }
        false
    }

    fn finish_active_reply(&mut self) {
        self.flush_throttled_reply();
        self.active_reply = None;
    }

    /// Appends streamed text to the active assistant row. Returns `true` when a throttled raw
    /// streaming tail remains unparsed so the window can schedule a single deferred reparse.
    pub fn append_text(&mut self, text: String) -> bool {
        if text.is_empty() {
            return false;
        }
        self.end_thought();
        self.turn_has_text = true;
        if let Some(index) = self.active_reply {
            if let Row::Assistant {
                markdown,
                rendered,
                fresh,
                ..
            } = &mut self.rows[index]
            {
                let now = Instant::now();
                let fading = Duration::from_millis(theme::WORD);
                fresh.retain(|(_, at)| now.duration_since(*at) < fading);
                // A blank line or a closing mark shows nothing new, so nothing fades for it.
                if crate::motion::shows_something(&text) {
                    fresh.push((markdown.len(), now));
                }
                markdown.push_str(&text);
                let should_reparse = match rendered.borrow().as_ref() {
                    None => false,
                    Some(cached) => {
                        markdown.len() < STREAM_REPARSE_THRESHOLD
                            || cached.parsed_at.elapsed() >= STREAM_REPARSE_INTERVAL
                    }
                };
                if should_reparse {
                    rendered.borrow_mut().take();
                }
                let deferred_tail = rendered
                    .borrow()
                    .as_ref()
                    .is_some_and(|cached| cached.parsed_len < markdown.len());
                self.list.remeasure_items(index..index + 1);
                return deferred_tail;
            }
        } else {
            self.active_reply = Some(self.push(Row::assistant(text)));
            self.turn_reply = self.active_reply;
        }
        false
    }

    /// The gateway's own text of the reply the turn streamed last (`message.complete`'s, or a
    /// `message.interim`'s; `streamed`: the gateway reported it streamed): whitespace the stream
    /// lost comes back. Whether it is that reply.
    fn repair_reply(&mut self, text: &str, streamed: bool) -> bool {
        let Some(index) = self.turn_reply else {
            return false;
        };
        let Some(Row::Assistant {
            markdown,
            rendered,
            fresh,
            ..
        }) = self.rows.get_mut(index)
        else {
            return false;
        };
        let Some(changed) = crate::reply_text::adopt(markdown, text, streamed) else {
            return false;
        };
        if changed {
            rendered.borrow_mut().take();
            fresh.clear();
            self.list.remeasure_items(index..index + 1);
        }
        true
    }

    pub fn finish_segment(&mut self, text: String, already_streamed: bool) {
        // An interim the gateway thinks unstreamed may still be the reply that streamed here.
        let shown = self.repair_reply(&text, already_streamed);
        self.finish_active_reply();
        self.turn_reply = None;
        if !already_streamed && !shown && !text.is_empty() {
            self.turn_has_text = true;
            self.push(Row::assistant(text));
        }
    }

    pub fn finish_turn(&mut self, text: Option<String>) {
        self.finish_completion(text, false);
    }

    pub fn finish_completion(&mut self, text: Option<String>, failed: bool) {
        self.peer_at = None;
        self.end_thought();
        let repaired = self.turn_has_text && text.as_deref().is_some_and(|t| self.repair_reply(t, true));
        self.finish_active_reply();
        self.turn_reply = None;
        if crate::reply_text::needs_final_row(self.turn_has_text, repaired, failed)
            && let Some(text) = text.filter(|text| !text.trim().is_empty())
        {
            self.push(Row::assistant(text));
        }
        self.turn_has_text = false;
        for index in self.active_tools.drain(..) {
            if let Row::Tool(tool) = &mut self.rows[index] {
                tool.finish(None);
                tool.summary = Some("No result received".into());
                remeasure(&self.list, &self.grouping, index);
            }
        }
    }

    pub fn start_tool(
        &mut self,
        id: String,
        name: String,
        arguments: String,
        context: Option<String>,
        preview: Option<String>,
    ) {
        self.end_thought();
        if !id.is_empty() && self.active_tool(&id, &name).is_some() {
            return;
        }
        self.finish_active_reply();
        self.turn_reply = None;
        let mut tool = Tool::new(id, name, arguments, context, None, true);
        tool.preview = preview.clone();
        tool.progress = preview;
        let index = self.push(Row::Tool(Box::new(tool)));
        self.active_tools.push(index);
    }

    pub fn progress_tool(
        &mut self,
        id: &str,
        name: &str,
        message: Option<String>,
        percent: Option<f64>,
    ) {
        if let Some(position) = self.active_tool(id, name) {
            let index = self.active_tools[position];
            if let Row::Tool(tool) = &mut self.rows[index] {
                if message.is_some() {
                    tool.progress = message;
                }
                if percent.is_some() {
                    tool.percent = percent;
                }
                remeasure(&self.list, &self.grouping, index);
            }
        }
    }

    pub fn complete_tool(
        &mut self,
        id: String,
        name: String,
        output: String,
        summary: Option<String>,
        duration: Option<f64>,
        diff: Option<String>,
    ) {
        if let Some(position) = self.active_tool(&id, &name) {
            let index = self.active_tools.remove(position);
            if let Row::Tool(tool) = &mut self.rows[index] {
                tool.finish(Some(output));
                tool.finished = Some(Instant::now());
                tool.summary = summary;
                tool.duration = duration;
                tool.set_diff(diff);
                remeasure(&self.list, &self.grouping, index);
            }
        } else {
            // A resumed session can receive a result for a call that began before it attached.
            self.finish_active_reply();
            self.turn_reply = None;
            let mut tool = Tool::new(id, name, String::new(), None, Some(output), false);
            tool.summary = summary;
            tool.duration = duration;
            tool.set_diff(diff);
            self.push(Row::Tool(Box::new(tool)));
        }
    }

    fn active_tool(&self, id: &str, name: &str) -> Option<usize> {
        self.active_tools.iter().rposition(|&index| {
            matches!(&self.rows[index], Row::Tool(tool) if
                (!id.is_empty() && tool.id == id) || (id.is_empty() && tool.name == name))
        })
    }

    fn push(&mut self, row: Row) -> usize {
        // Usually the peer prompt arrives first and clears peer_at. Reserve a place only
        // when something else actually arrives ahead of it. Never insert above a live row.
        if self.peer_at == Some(self.rows.len()) {
            let at = self.rows.len();
            self.rows.push(Row::PeerSlot(None));
            self.list.splice(at..at, 1);
        }
        let index = self.rows.len();
        self.rows.push(row);
        self.list.splice(index..index, 1);
        self.arrived.insert(index, Instant::now());
        self.regroup();
        self.rows_added();
        index
    }

    fn rows_added(&mut self) {
        // New rows never move a reader who scrolled up: they mark the rows unseen.
        self.follow = timeline_follow(
            TimelineFollowState {
                following: !away_from_end(&self.list),
                ..self.follow
            },
            TimelineFollowEvent::RowsAdded,
        );
    }

    pub fn add_approval(&mut self, prompt: ApprovalPrompt) -> bool {
        if prompt.prompt_id.is_empty() {
            return false;
        }
        if let Some(&index) = self.approval_rows.get(&prompt.prompt_id)
            && let Row::Approval(existing) = &mut self.rows[index]
        {
            if prompt.execution_generation <= existing.prompt.execution_generation {
                return false;
            }
            if existing.is_open() {
                existing.replace(prompt);
                self.list.remeasure_items(index..index + 1);
                return true;
            }
        }
        self.finish_active_reply();
        let id = prompt.prompt_id.clone();
        let index = self.push(Row::Approval(Approval::new(prompt)));
        self.open_prompts.on_open();
        if let Some(old_index) = self.approval_rows.insert(id, index) {
            self.settle_approval(old_index);
        }
        true
    }

    pub fn approval_target(&self, row: usize) -> Option<crate::approval::Target> {
        let Row::Approval(card) = self.rows.get(row)? else { return None };
        Some(card.target())
    }

    pub fn approval_id(&self, row: usize, choice: Choice) -> Option<&str> {
        let Row::Approval(approval) = self.rows.get(row)? else {
            return None;
        };
        approval
            .can_answer(choice)
            .then_some(&approval.prompt.prompt_id)
    }

    pub fn settle_prompt(&mut self, id: &str) {
        if let Some(&index) = self.approval_rows.get(id) {
            self.settle_approval(index);
        }
        if let Some(&index) = self.clarify_rows.get(id) {
            let transition = self.clarify_mut(index).map(|card| {
                let was_open = card.is_open();
                card.settle();
                (was_open, card.is_open())
            });
            if let Some((was_open, is_open)) = transition {
                self.open_prompts.on_transition(was_open, is_open);
                self.list.remeasure_items(index..index + 1);
            }
        }
        if let Some(&index) = self.secure_rows.get(id) {
            self.secure_answered(index, Ok(()));
        }
    }

    fn settle_approval(&mut self, index: usize) {
        if let Some(Row::Approval(approval)) = self.rows.get_mut(index) {
            let was_open = approval.is_open();
            approval.settle();
            let is_open = approval.is_open();
            self.open_prompts.on_transition(was_open, is_open);
            self.list.remeasure_items(index..index + 1);
        }
    }

    pub fn answer_approval(
        &mut self,
        index: usize,
        target: &crate::approval::Target,
        choice: Choice,
        result: Result<String, hermes_core::HermesError>,
    ) {
        if let Some(Row::Approval(approval)) = self.rows.get_mut(index) {
            let was_open = approval.is_open();
            approval.answered(target, choice, result);
            let is_open = approval.is_open();
            self.open_prompts.on_transition(was_open, is_open);
            self.list.remeasure_items(index..index + 1);
        }
    }

    pub fn add_clarify(&mut self, prompt: ClarifyPrompt, cx: &mut App) -> Option<usize> {
        if prompt.request_id.is_empty() {
            return None;
        }
        if let Some(&index) = self.clarify_rows.get(&prompt.request_id)
            && let Some(card) = self.clarify_mut(index)
        {
            let was_open = card.is_open();
            card.merge_replay(prompt.answers, cx);
            let is_open = card.is_open();
            self.open_prompts.on_transition(was_open, is_open);
            self.list.remeasure_items(index..index + 1);
            return None;
        }
        self.finish_active_reply();
        let id = prompt.request_id.clone();
        let index = self.push(Row::Clarify(Clarify::new(prompt, cx)));
        self.open_prompts.on_open();
        self.clarify_rows.insert(id, index);
        Some(index)
    }

    pub fn clarify_mut(&mut self, index: usize) -> Option<&mut Clarify> {
        match self.rows.get_mut(index)? {
            Row::Clarify(card) => Some(card),
            _ => None,
        }
    }

    pub fn clarify_action(
        &mut self,
        index: usize,
        action: ClarifyAction,
        cx: &App,
    ) -> Option<(String, ClarifyAnswer)> {
        let (was_open, is_open, answer) = {
            let card = self.clarify_mut(index)?;
            let was_open = card.is_open();
            let answer = card.act(action, cx).map(|answer| (card.id.clone(), answer));
            (was_open, card.is_open(), answer)
        };
        self.open_prompts.on_transition(was_open, is_open);
        self.list.remeasure_items(index..index + 1);
        answer
    }

    pub fn clarify_answered(
        &mut self,
        index: usize,
        answer: ClarifyAnswer,
        result: Result<(), String>,
    ) {
        let transition = self.clarify_mut(index).map(|card| {
            let was_open = card.is_open();
            card.answered(answer, result);
            (was_open, card.is_open())
        });
        if let Some((was_open, is_open)) = transition {
            self.open_prompts.on_transition(was_open, is_open);
            self.list.remeasure_items(index..index + 1);
        }
    }

    pub fn add_secure(&mut self, prompt: secure::Prompt) -> bool {
        let id = prompt.id().to_owned();
        if id.is_empty() || self.secure_rows.contains_key(&id) {
            return false;
        }
        self.finish_active_reply();
        let index = self.push(Row::Secure(secure::Card {
            prompt,
            closed: false,
            error: None,
            skipped: false,
        }));
        self.open_prompts.on_open();
        self.secure_rows.insert(id, index);
        true
    }

    pub fn secure_prompt(&self, index: usize) -> Option<&secure::Prompt> {
        let Row::Secure(card) = self.rows.get(index)? else {
            return None;
        };
        (!card.closed).then_some(&card.prompt)
    }

    /// The owner chose Skip: once it settles, the card says so.
    pub fn mark_secure_skip(&mut self, index: usize, skipped: bool) {
        if let Some(Row::Secure(card)) = self.rows.get_mut(index) {
            card.skipped = skipped;
        }
    }

    pub fn secure_answered(&mut self, index: usize, result: Result<(), String>) {
        if let Some(Row::Secure(card)) = self.rows.get_mut(index)
            && !card.closed
        {
            card.closed = result.is_ok();
            card.error = result.err();
            if card.closed {
                self.open_prompts.on_close();
            }
            self.list.remeasure_items(index..index + 1);
        }
    }

    fn at(&self, row: usize, part: usize) -> At {
        At {
            scope: self.scope.clone(),
            block: (row, part),
        }
    }

    pub fn toggle_tool(&mut self, index: usize) {
        if let Some(Row::Tool(tool)) = self.rows.get_mut(index) {
            tool.expanded = !tool.expanded;
            tool.toggled = Some(Instant::now());
            remeasure(&self.list, &self.grouping, index);
        }
    }

    /// An approval's whole command, past the four lines it folds after.
    pub fn toggle_full_request(&mut self, index: usize) {
        if let Some(Row::Approval(approval)) = self.rows.get_mut(index) {
            approval.full = !approval.full;
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// The answer the owner pressed, shown with a ring in its button until it settles.
    pub fn press_approval(&mut self, index: usize, choice: Choice) {
        if let Some(Row::Approval(approval)) = self.rows.get_mut(index) {
            approval.press(choice);
            self.list.remeasure_items(index..index + 1);
        }
    }

    /// The prompts still waiting, in the thread's order: their rows and kinds (R9).
    pub fn open_prompts(&self) -> Vec<(usize, PendingPromptKind)> {
        let mut prompts: Vec<(usize, PendingPromptKind)> = self
            .approval_rows
            .values()
            .chain(self.clarify_rows.values())
            .chain(self.secure_rows.values())
            .filter_map(|&index| {
                let kind = match self.rows.get(index)? {
                    Row::Approval(card) if card.is_open() => PendingPromptKind::Approval,
                    Row::Clarify(card) if card.is_open() => PendingPromptKind::Clarify,
                    Row::Secure(card) if !card.closed => {
                        if card.prompt.is_sudo() {
                            PendingPromptKind::Sudo
                        } else {
                            PendingPromptKind::Secret
                        }
                    }
                    _ => return None,
                };
                Some((index, kind))
            })
            .collect();
        prompts.sort_by_key(|(index, _)| *index);
        prompts.dedup_by_key(|(index, _)| *index);
        prompts
    }

    /// The open prompt at `index`: its id and, for an approval, the generation drawn (§4).
    pub fn open_prompt_id(&self, index: usize) -> Option<(String, Option<i64>)> {
        match self.rows.get(index)? {
            Row::Approval(card) if card.is_open() => {
                Some((card.prompt.prompt_id.clone(), card.prompt.execution_generation))
            }
            Row::Clarify(card) if card.is_open() => Some((card.id.clone(), None)),
            Row::Secure(card) if !card.closed => Some((card.prompt.id().to_owned(), None)),
            _ => None,
        }
    }

    /// The chat's open prompts as the notice board takes them: id, kind and
    /// approval generation, in the thread's order.
    pub fn open_chat_prompts(&self) -> Vec<(String, PendingPromptKind, Option<i64>)> {
        self.open_prompts()
            .into_iter()
            .filter_map(|(row, kind)| {
                let (id, generation) = self.open_prompt_id(row)?;
                Some((id, kind, generation))
            })
            .collect()
    }

    /// The row of the open prompt `prompt_id`, if it still waits.
    pub fn open_prompt_row(&self, prompt_id: &str) -> Option<usize> {
        self.open_prompts()
            .into_iter()
            .map(|(row, _)| row)
            .find(|&row| self.open_prompt_id(row).is_some_and(|(id, _)| id == prompt_id))
    }

    /// The open prompts and whether each card is on screen: the scroll arrow's dot
    /// (`prompt_arrow_dot`) shows while one is not.
    pub fn pending_prompt_items(
        &self,
        prompts: &[(usize, PendingPromptKind)],
    ) -> Vec<PendingPromptItem> {
        prompts
            .iter()
            .map(|&(index, kind)| PendingPromptItem {
                kind,
                in_view: row_on_screen(&self.list, index),
            })
            .collect()
    }

    /// Brings a prompt's card to the middle of the thread (a notice opened this chat at it).
    pub fn reveal(&mut self, index: usize) {
        let viewport = f32::from(self.list.viewport_bounds().size.height);
        self.list.scroll_to(gpui::ListOffset {
            item_ix: index,
            offset_in_item: px(0.),
        });
        self.list.scroll_by(px(-(viewport / 3.).max(0.)));
        self.follow.following = false;
    }

    /// Whether `index` is the first part of its turn: no part of the turn before it (notices do
    /// not count). It carries the owner header.
    fn first_of_turn(&self, index: usize) -> bool {
        self.previous_part(index)
            .is_none_or(|row| matches!(row, Row::User { .. }))
    }

    fn previous_part(&self, index: usize) -> Option<&Row> {
        self.rows[..index.min(self.rows.len())]
            .iter()
            .rev()
            .find(|row| {
                !matches!(
                    row,
                    Row::Notice { .. } | Row::GatewayNotice { .. } | Row::PeerSlot(_)
                )
            })
    }

    /// Whether `index` belongs to the newest turn.
    fn in_newest_turn(&self, index: usize) -> bool {
        self.last_user.is_none_or(|user| index > user)
    }

    /// Whether the reply at `index` ends a turn that is over: its actions row goes under it.
    fn ends_finished_turn(&self, index: usize) -> bool {
        let last_part = self
            .rows
            .get(index + 1)
            .is_none_or(|next| matches!(next, Row::User { .. }));
        last_part && !(self.turn_running && self.in_newest_turn(index))
    }

    fn turn_header(
        &self,
        index: usize,
        bot_mark: Option<&crate::bot_mark::BotMarkSpec>,
    ) -> gpui::Div {
        let newest = self.in_newest_turn(index);
        let phase = hermes_core::turn_phase(
            self.turn_running && newest,
            newest && self.waiting() > 0,
            index < self.rows.len(),
        );
        let waiting = phase == hermes_core::TurnPhase::Waiting;
        let mut line = div()
            .w_full()
            .flex()
            .gap(px(6.))
            .items_center()
            .text_size(px(13.))
            .text_color(theme::muted());
        if let Some(owner) = bot_mark {
            let mut spec = owner.clone();
            spec.key = format!("{}/turn/{index}/{}", self.scope, spec.key).into();
            spec.status = hermes_core::BotRowStatus {
                working: matches!(
                    phase,
                    hermes_core::TurnPhase::Loading | hermes_core::TurnPhase::Streaming
                ),
                needs_you: waiting,
                error: newest && self.ends_in_error(),
                ..Default::default()
            };
            let name = spec.name.clone();
            line = line
                .child(crate::bot_mark::bot_mark(spec, 22.))
                .child(div().max_w(px(180.)).truncate().child(name));
        }
        line.when(waiting, |line| line.child("· Waiting for you"))
    }

    fn turn_part(
        &self,
        index: usize,
        bot_mark: Option<&crate::bot_mark::BotMarkSpec>,
        part: impl IntoElement,
    ) -> gpui::Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(self.first_of_turn(index), |column| {
                column.child(self.turn_header(index, bot_mark))
            })
            .child(part)
    }

    pub fn render_row(
        &self,
        index: usize,
        interactive: bool,
        controls_enabled: bool,
        sending_prompt: bool,
        media_ctx: MediaContext<'_>,
        bot_mark: Option<&crate::bot_mark::BotMarkSpec>,
        cx: &App,
        on_action: impl Fn(RowAction, &mut gpui::Window, &mut App) + 'static,
    ) -> AnyElement {
        if index >= self.rows.len() {
            return self.typing_row(bot_mark);
        }
        // A run's steps are drawn by the run, on its first part's row.
        if self.grouping.is_inside_run(index) {
            return div().into_any_element();
        }
        let shared: Controls = Rc::new(on_action);
        let controls = &shared;
        let on_action = {
            let shared = shared.clone();
            move |action, window: &mut gpui::Window, cx: &mut App| shared(action, window, cx)
        };
        let arriving = self
            .arrived
            .get(&index)
            .is_some_and(|at| at.elapsed() < ARRIVAL);
        // A new turn (the owner's message, Hermes's first part, a notice) stands apart from the
        // last; the parts of one turn sit closer.
        let gap = match &self.rows[index] {
            Row::Notice {
                level: NoticeLevel::ReviewSummary,
                ..
            } => 6.,
            Row::User { .. } | Row::Notice { .. } | Row::GatewayNotice { .. } => TURN_GAP,
            _ if self.first_of_turn(index) => TURN_GAP,
            _ => PART_GAP,
        };
        let row: AnyElement = match &self.rows[index] {
            Row::PeerSlot(_) => return div().into_any_element(),
            Row::User {
                text,
                attachments,
                files,
                row_id,
            } => {
                let offered = chat_view::actions(
                    true,
                    !text.is_empty(),
                    row_id.is_some(),
                    false,
                    self.history_actions,
                    true,
                );
                message_menu(
                    div().id(("user-message", index)),
                    text.to_string(),
                    *row_id,
                    offered.clone(),
                    controls,
                )
                .group("message")
                .w_full()
                .pl(px(48.))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(8.))
                .children(attachments.iter().map(|name| sent_file_card(name)))
                .children(file_cards(
                    files,
                    self.expanded_pictures.contains(&index),
                    media_ctx,
                    cx,
                    on_action,
                ))
                .when(!text.is_empty(), |row| {
                    // A raised SURFACE_ALT bubble, its corner by the composer tucked in.
                    let bubble = div()
                        .max_w(px(620.))
                        .min_w_0()
                        .px(px(15.))
                        .py(px(11.))
                        .rounded(px(tokens::BUBBLE_RADIUS))
                        .rounded_br(px(tokens::BUBBLE_TAIL_RADIUS))
                        .bg(theme::surface_alt())
                        .text_color(theme::text())
                        .text_size(px(READING_SIZE))
                        .line_height(px(READING_LINE))
                        .child(select::text(
                            self.at(index, 0),
                            text.clone(),
                            Vec::new(),
                            Vec::new(),
                        ));
                    row.child(
                        div()
                            .w_full()
                            .flex()
                            .justify_end()
                            .items_center()
                            .gap(px(6.))
                            .child(message_actions(
                                &self.scope,
                                index,
                                text.to_string(),
                                *row_id,
                                &offered,
                                controls,
                            ))
                            .child(bubble),
                    )
                })
                .into_any_element()
            }
            Row::Thought {
                text,
                streaming,
                open,
                started,
                took,
                toggled,
            } => {
                let toggle = controls.clone();
                self.turn_part(
                    index,
                    bot_mark,
                    thought_view(
                        self.at(index, 0),
                        text,
                        Timing {
                            streaming: *streaming,
                            started: *started,
                            took: *took,
                        },
                        *open,
                        crate::motion::unfolding(toggled.map(|at| at.elapsed())),
                        move |window, cx| toggle(RowAction::ToggleThought, window, cx),
                    ),
                )
                .into_any_element()
            }
            Row::Notice {
                text,
                level: NoticeLevel::ReviewSummary,
                open,
                ..
            } => {
                let controls = controls.clone();
                let display = if *open {
                    text.clone()
                } else {
                    text.replace(['\n', '\r'], " ").into()
                };
                div()
                    .id("review-summary")
                    .w_full()
                    .flex()
                    .gap(px(6.))
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .text_color(theme::muted())
                    .role(gpui::Role::Button)
                    .aria_expanded(*open)
                    .cursor_pointer()
                    .child(
                        div()
                            .pt(px(2.))
                            .child(theme::icon("sparkles", 12., theme::muted())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(!*open, |d| d.truncate())
                            .child(display),
                    )
                    .on_click(move |_, window, cx| controls(RowAction::ToggleThought, window, cx))
                    .into_any_element()
            }
            Row::Notice { failure: Some(card), .. } => div()
                .w_full().flex().justify_center()
                .child(failure_card(card, index, interactive && self.history_actions, controls))
                .into_any_element(),
            Row::Notice { text, level, .. } => div()
                .w_full()
                .flex()
                .justify_center()
                .child(notice_capsule(text.clone(), *level))
                .into_any_element(),
            Row::GatewayNotice {
                title,
                details,
                open,
            } => {
                let controls = controls.clone();
                let glyph = theme::icon("info", 14., theme::muted());
                let header = div()
                    .id("gateway-notice")
                    .px(px(12.))
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(glyph)
                    .child(div().min_w_0().child(title.clone()))
                    .when(!details.is_empty(), move |header| {
                        header
                            .role(gpui::Role::Button)
                            .aria_expanded(*open)
                            .cursor_pointer()
                            .child(theme::disclosure(
                                format!("notice-chevron/{index}"),
                                *open,
                                false,
                                11.,
                                theme::faint(),
                            ))
                            .on_click(move |_, window, cx| {
                                controls(RowAction::ToggleThought, window, cx)
                            })
                    });
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .max_w(relative(0.92))
                            .rounded(px(14.))
                            .bg(theme::surface())
                            .text_size(px(CAPTION_SIZE))
                            .line_height(px(17.))
                            .text_color(theme::muted())
                            .child(header)
                            .when(*open, |card| {
                                card.child(
                                    div()
                                        .px(px(12.))
                                        .pb(px(9.))
                                        .font_family(theme::FONT_MONO)
                                        .text_size(px(CAPTION_SIZE - 0.5))
                                        .line_height(px(18.))
                                        .child(select::text(
                                            self.at(index, 0),
                                            details.clone(),
                                            Vec::new(),
                                            Vec::new(),
                                        )),
                                )
                            }),
                    )
                    .into_any_element()
            }
            Row::Assistant {
                markdown,
                rendered,
                row_id,
                cron,
                fresh,
            } => {
                ensure_assistant_rendered(markdown, rendered);
                let cached = rendered.borrow();
                let cached = cached.as_ref().expect("rendered assistant initialized");
                let tail_start = crate::text_mask::clamp_char_boundary(markdown, cached.parsed_len);
                let tail = &markdown[tail_start..];
                let is_streaming = self.active_reply == Some(index);
                // What just streamed in fades up at the end of the reply; words already shown
                // never animate again. The caret's blink keeps frames coming while it does.
                let fading: Vec<(usize, f32)> = if is_streaming && !theme::reduce_motion() {
                    fresh
                        .iter()
                        .map(|(start, at)| (*start, crate::motion::word_opacity(at.elapsed())))
                        .filter(|(_, visible)| *visible < 1.)
                        .collect()
                } else {
                    Vec::new()
                };
                let fade = |shown: &str| crate::motion::fading_tail(shown, markdown, &fading);
                let last = cached.blocks.len().checked_sub(1);
                let block_elements: Vec<AnyElement> = cached
                    .blocks
                    .iter()
                    .enumerate()
                    .map(|(part, block)| {
                        if tail.is_empty() && !fading.is_empty() && Some(part) == last {
                            markdown::render_fading(block, self.at(index, part), &fade)
                        } else {
                            markdown::render(block, self.at(index, part))
                        }
                    })
                    .collect();
                let tail_element = (!tail.is_empty()).then(|| {
                    div()
                        .text_size(px(READING_SIZE))
                        .line_height(px(READING_LINE))
                        .child(select::text(
                            self.at(
                                index,
                                crate::palette::streaming_tail_part(cached.blocks.len()),
                            ),
                            tail.to_owned(),
                            markdown::faded(&[], &fade(tail)),
                            Vec::new(),
                        ))
                        .into_any_element()
                });
                let cards = file_cards(
                    &cached.files,
                    self.expanded_pictures.contains(&index),
                    media_ctx,
                    cx,
                    {
                        let controls = controls.clone();
                        move |action, window, cx| controls(action, window, cx)
                    },
                );
                let caret = is_streaming.then(|| {
                    caret(SharedString::from(format!(
                        "{}/stream-caret/{index}",
                        self.scope
                    )))
                });
                let newest = self.in_newest_turn(index);
                let offered = chat_view::actions(
                    false,
                    !markdown.trim().is_empty(),
                    row_id.is_some(),
                    newest,
                    self.history_actions,
                    true,
                );
                let actions_row = (!is_streaming && self.ends_finished_turn(index)).then(|| {
                    reply_actions(
                        &self.scope,
                        index,
                        markdown.clone(),
                        *row_id,
                        &offered,
                        newest,
                        controls,
                    )
                });
                let menu_actions = if self.ends_finished_turn(index) {
                    offered
                } else {
                    offered
                        .into_iter()
                        .filter(|action| *action != ChatMessageAction::Retry)
                        .collect()
                };
                self.turn_part(
                    index,
                    bot_mark,
                    message_menu(
                        div().id(("reply", index)),
                        markdown.clone(),
                        *row_id,
                        menu_actions,
                        controls,
                    )
                    .group("message")
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .min_w_0()
                    .children(cron.clone().map(cron_label))
                    .children(block_elements)
                    .children(tail_element)
                    .children(caret)
                    .children(cards)
                    .children(actions_row),
                )
                .into_any_element()
            }
            Row::Tool(tool) => {
                let part = match self.grouping.run(index) {
                    Some(range) => self.run_card(index, range, controls),
                    None => {
                        let toggle = controls.clone();
                        tool_cards::card(
                            self.at(index, 0),
                            tool,
                            controls,
                            move |window, cx| toggle(RowAction::ToggleTool, window, cx),
                        )
                    }
                };
                self.turn_part(index, bot_mark, part).into_any_element()
            }
            Row::SideAnswer {
                header,
                btw,
                markdown,
                rendered,
            } => {
                ensure_assistant_rendered(markdown, rendered);
                let cached = rendered.borrow();
                let blocks = cached
                    .as_ref()
                    .map(|cached| {
                        cached
                            .blocks
                            .iter()
                            .enumerate()
                            .map(|(part, block)| markdown::render(block, self.at(index, part)))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                // README §2 Assistant reply: a SURFACE r15 card with a caption header (iOS's).
                self.turn_part(
                    index,
                    bot_mark,
                    div()
                        .w_full()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .rounded(px(tokens::TOOL_CARD_RADIUS))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::surface())
                        .when(!header.is_empty(), |card| {
                            card.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(px(CAPTION_SIZE))
                                    .line_height(px(16.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme::muted())
                                    .child(theme::icon(
                                        if *btw { "messages-square" } else { "clock" },
                                        12.,
                                        theme::muted(),
                                    ))
                                    .child(div().min_w_0().truncate().child(header.clone())),
                            )
                        })
                        .children(blocks),
                )
                .into_any_element()
            }
            Row::Approval(approval) => {
                let on_action = Rc::new(on_action);
                self.turn_part(
                    index,
                    bot_mark,
                    approval.render(
                        bot_mark.map_or("Hermes", |owner| owner.name.as_str()),
                        self.at(index, 0),
                        controls_enabled,
                        sending_prompt,
                        move |action, window, cx| on_action(action, window, cx),
                    ),
                )
                .into_any_element()
            }
            Row::Secure(card) => {
                let on_action = Rc::new(on_action);
                self.turn_part(
                    index,
                    bot_mark,
                    card.render(controls_enabled, sending_prompt, move |skip, window, cx| {
                        on_action(RowAction::Secure(skip), window, cx)
                    }),
                )
                .into_any_element()
            }
            Row::Clarify(card) => {
                let on_action = Rc::new(on_action);
                self.turn_part(
                    index,
                    bot_mark,
                    card.render(
                        self.at(index, 0),
                        controls_enabled,
                        sending_prompt,
                        cx,
                        move |action, window, cx| on_action(RowAction::Clarify(action), window, cx),
                    ),
                )
                .into_any_element()
            }
        };
        // A list item ignores auto margins, so the column is centred from outside.
        let row = div().w_full().flex().justify_center().child(
            div()
                .w_full()
                .max_w(px(theme::CONTENT_WIDTH))
                .px(px(SIDE_PADDING))
                .pt(px(gap))
                .child(row),
        );
        // One ID for the row whether or not it is still arriving, so what animates inside it
        // (a ✓, a ring, an unfolding card) keeps its state when the arrival ends.
        let id = SharedString::from(format!("{}/arrive/{index}", self.scope));
        if !arriving {
            return theme::settled(id, row).into_any_element();
        }
        // What you send springs up out of the composer (`bounce`); a part of the turn rises on
        // the gentler `spring`; a review summary fades in over 150 ms (none with Reduce Motion);
        // other notices ease up.
        match &self.rows[index] {
            Row::Notice {
                level: NoticeLevel::ReviewSummary,
                ..
            } => {
                if theme::reduce_motion() {
                    theme::settled(id, row).into_any_element()
                } else {
                    row.with_animation(
                        id,
                        gpui::Animation::new(Duration::from_millis(150))
                            .with_easing(theme::smooth()),
                        |element, delta| element.opacity(delta),
                    )
                    .into_any_element()
                }
            }
            Row::User { .. } => {
                let from = gpui::point(0., tokens::SEND_TRAVEL);
                theme::arrive(row, id, theme::MOVE, theme::bounce(), from).into_any_element()
            }
            Row::Notice { .. } | Row::GatewayNotice { .. } => {
                theme::arrive(row, id, 260, theme::smooth(), gpui::point(0., 8.))
                    .into_any_element()
            }
            _ => {
                let from = gpui::point(0., tokens::RISE_TRAVEL);
                theme::arrive(row, id, theme::MOVE, theme::spring(), from).into_any_element()
            }
        }
    }

    /// A run of calls (R2, R3): the step running now (else the last) names it, with how many
    /// steps and the run's state; folded, its progress or command under it; opened, the steps.
    fn run_card(&self, head: usize, range: std::ops::Range<usize>, controls: &Controls) -> AnyElement {
        let steps: Vec<(usize, Step<'_>)> = range
            .clone()
            .filter_map(|index| match &self.rows[index] {
                Row::Tool(tool) => Some((index, Step::Call(tool))),
                Row::Thought {
                    text,
                    streaming,
                    open,
                    started,
                    took,
                    toggled,
                } => Some((
                    index,
                    Step::Thought {
                        text,
                        timing: Timing {
                            streaming: *streaming,
                            started: *started,
                            took: *took,
                        },
                        open: *open,
                        toggled: *toggled,
                    },
                )),
                _ => None,
            })
            .collect();
        // The run is the end of a turn still running: it stays live while the model works past it.
        let ends_running_turn =
            self.turn_running && range.end == self.rows.len() && self.in_newest_turn(head);
        tool_cards::run(self.at(head, 0), &steps, ends_running_turn, controls)
    }

    /// Hermes is on it and has nothing to show yet: "Thinking" under a sweep of light and the
    /// seconds so far, in the owner header. What the agent says it is doing
    /// (a status line, never its spinner) follows quietly.
    fn typing_row(&self, bot_mark: Option<&crate::bot_mark::BotMarkSpec>) -> AnyElement {
        let index = self.rows.len();
        let since = self.typing_since.unwrap_or_else(Instant::now);
        let line = div()
            .min_h(px(26.))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(LABEL_SIZE))
            .line_height(px(LABEL_LINE))
            .text_color(theme::muted())
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(theme::shimmer(
                        SharedString::from(format!("{}/typing-shimmer", self.scope)),
                        chat_view::thought_label(true, None),
                    )),
            )
            .child(ticking(
                SharedString::from(format!("{}/typing-seconds", self.scope)),
                chat_view::running_for(since.elapsed()),
            ))
            .children(self.status.clone().map(|status| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::faint())
                    .child(status)
            }));
        let row = self
            .turn_header(index, bot_mark)
            .child(line.flex_1().min_w_0());
        let gap = TURN_GAP;
        theme::arrive(
            div().w_full().flex().justify_center().child(
                div()
                    .w_full()
                    .max_w(px(theme::CONTENT_WIDTH))
                    .px(px(SIDE_PADDING))
                    .pt(px(gap))
                    .child(row),
            ),
            SharedString::from(format!("{}/typing", self.scope)),
            theme::MOVE,
            theme::spring(),
            gpui::point(0., tokens::RISE_TRAVEL),
        )
        .into_any_element()
    }

    /// What the agent says it is doing while the Thinking row is up.
    pub fn set_status(&mut self, status: Option<String>) {
        self.status = status;
    }
}

/// A part of a run, as its card draws it.
enum Step<'a> {
    Call(&'a Tool),
    Thought {
        text: &'a str,
        timing: Timing,
        open: bool,
        toggled: Option<Instant>,
    },
}

/// The space between turns, and between the parts of one.
const TURN_GAP: f32 = 22.;
const PART_GAP: f32 = 12.;
/// The thread's side padding inside its 780 column.
const SIDE_PADDING: f32 = 28.;
/// Reading text (replies, bubbles), labels and captions (README §1, desktop).
pub(crate) const READING_SIZE: f32 = 14.5;
pub(crate) const READING_LINE: f32 = 23.;
pub(crate) const LABEL_SIZE: f32 = 13.;
pub(crate) const LABEL_LINE: f32 = 18.;
pub(crate) const CAPTION_SIZE: f32 = 12.;

/// "Cron · <job>" with a clock, above a cron job's report.
fn cron_label(job: SharedString) -> gpui::Div {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(CAPTION_SIZE))
        .line_height(px(16.))
        .text_color(theme::muted())
        .child(theme::icon("clock", 12., theme::muted()))
        .child(div().min_w_0().truncate().child(format!("Cron · {job}")))
}

/// The block caret that ends a streaming reply: 8 × 1 em of TEXT at .8, blinking once a second;
/// still with Reduce motion on.
fn caret(id: SharedString) -> AnyElement {
    let block = div()
        .w(px(8.))
        .h(px(READING_SIZE))
        .rounded(px(2.))
        .bg(theme::text())
        .opacity(0.8);
    if theme::reduce_motion() {
        return block.into_any_element();
    }
    block
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1000)).repeat(),
            |caret, delta| caret.opacity(if delta < 0.5 { 0.8 } else { 0. }),
        )
        .into_any_element()
}

pub(crate) fn epoch_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_secs() as i64
}

fn failure_card(card: &hermes_core::TurnFailure, index: usize, enabled: bool, controls: &Controls) -> gpui::Div {
    use hermes_core::{TurnFailureAction as Action, TurnFailureKind};
    let tint = if card.retryable || card.kind == TurnFailureKind::RateLimit {
        theme::warning()
    } else {
        theme::danger()
    };
    let now = epoch_now();
    let mut row = div().max_w(relative(0.92)).px(px(12.)).py(px(8.)).rounded(px(14.))
        .bg(theme::surface()).flex().flex_col().gap(px(4.))
        .text_size(px(CAPTION_SIZE)).line_height(px(17.)).text_color(theme::muted())
        .child(div().text_color(tint).child(card.title.clone()))
        .children(card.body.clone());
    if let Some(reset) = card.resets_at {
        let offset = objc2_foundation::NSTimeZone::localTimeZone().secondsFromGMT() as i64;
        let clock = format!("{:02}:{:02}", chat_view::local_hour(reset, offset), (reset + offset).rem_euclid(3600) / 60);
        row = row.child(hermes_core::turn_reset_line(clock, reset, now));
    }
    if card.actions.contains(&Action::AddFallback) {
        row = row.child("Add a fallback with hermes fallback add");
    }
    if card.actions.contains(&Action::SwitchModel) {
        let switch = controls.clone();
        row = row.child(div().id(("failure-model", index)).role(gpui::Role::Button)
            .child("Switch model")
            .when(enabled, |button| button.cursor_pointer().text_color(theme::text())
                .on_click(move |_, window, cx| switch(RowAction::SwitchModel, window, cx))));
    }
    row
}

/// A notice the thread keeps (R12): a centred capsule with its level's glyph. A warning's glyph
/// is WARNING with MUTED words; an error is DANGER, glyph and words; "Stopped" is MUTED.
fn notice_capsule(text: SharedString, level: NoticeLevel) -> gpui::Div {
    let (glyph, size, ink) = match level {
        NoticeLevel::ReviewSummary => unreachable!("review summaries are inline"),
        NoticeLevel::Info => ("info", 14., theme::muted()),
        NoticeLevel::Warning => ("triangle-alert", 14., theme::warning()),
        NoticeLevel::Error => ("octagon-alert", 14., theme::danger()),
        NoticeLevel::Stopped => (chat_view::notice_glyph(level), 10., theme::muted()),
    };
    div()
        .max_w(relative(0.92))
        .px(px(12.))
        .py(px(5.))
        .rounded_full()
        .bg(theme::surface())
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(px(CAPTION_SIZE))
        .line_height(px(17.))
        .text_color(if level == NoticeLevel::Error {
            theme::danger()
        } else {
            theme::muted()
        })
        .child(div().size(px(14.)).flex_none().flex().items_center().justify_center().child(theme::icon(glyph, size, ink)))
        .child(div().min_w_0().child(text))
}

/// A file the owner sent from this computer that is not a picture.
fn sent_file_card(name: &str) -> gpui::Div {
    file_card_shell(name)
}

impl Row {
    fn assistant(markdown: String) -> Self {
        Self::Assistant {
            markdown,
            rendered: RefCell::new(None),
            row_id: None,
            cron: None,
            fresh: Vec::new(),
        }
    }

    /// A stored message as its rows: reasoning goes before the reply it led to.
    fn from_history(mut message: TranscriptMessage) -> Vec<Self> {
        // As the iOS and Android apps do: model-facing rows stay out of sight, and a compaction
        // summary is one line.
        match message.display_kind.as_deref() {
            Some("hidden") => return Vec::new(),
            Some("compaction") => {
                return vec![Self::Notice {
                    failure: None,
                    text: "Earlier messages were compacted.".into(),
                    level: NoticeLevel::Info,
                    open: false,
                }];
            }
            _ => {}
        }
        let mut rows = Vec::new();
        if message.role == "assistant"
            && let Some(text) = message.reasoning.take().filter(|r| !r.trim().is_empty())
        {
            rows.push(Self::Thought {
                text,
                streaming: false,
                open: false,
                started: None,
                took: None,
                toggled: None,
            });
        }
        let row_id = message.row_id;
        rows.extend(Self::stored(message).map(|mut row| {
            if let Self::User { row_id: id, .. } | Self::Assistant { row_id: id, .. } = &mut row {
                *id = row_id;
            }
            row
        }));
        rows
    }

    fn remote_user(text: String) -> Self {
        let message = user_message_files(text);
        Self::User {
            text: message.text.into(),
            attachments: Vec::new(),
            files: message
                .files
                .into_iter()
                .map(TranscriptFile::remote)
                .collect(),
            row_id: None,
        }
    }

    fn stored(message: TranscriptMessage) -> Option<Self> {
        // What the gateway wrote itself (a process ended, the model changed, …) is neither the
        // owner speaking nor a reply.
        if message.role != "tool"
            && let Some(notice) = gateway_notice(message.clone())
        {
            return Some(Self::GatewayNotice {
                title: notice.title.into(),
                details: notice.details.into(),
                open: false,
            });
        }
        match message.role.as_str() {
            "assistant" if !message.text.is_empty() => Some(Self::assistant(message.text)),
            "user" if !message.text.is_empty() => {
                // A cron job's report is the job's Markdown, not the owner speaking.
                if let Some(report) = cron_report(message.text.clone()) {
                    return Some(Self::Assistant {
                        markdown: report.text,
                        rendered: RefCell::new(None),
                        row_id: None,
                        cron: Some(report.job_name.into()),
                        fresh: Vec::new(),
                    });
                }
                Some(Self::remote_user(message.text))
            }
            "tool" => {
                let mut tool = Tool::new(
                    message.tool_call_id.unwrap_or_default(),
                    message.tool_name.unwrap_or_default(),
                    message.tool_args.unwrap_or_default(),
                    message.tool_context,
                    Some(message.text),
                    false,
                );
                tool.diff = message.inline_diff;
                Some(Self::Tool(Box::new(tool)))
            }
            _ => None,
        }
    }
}

type Controls = Rc<dyn Fn(RowAction, &mut gpui::Window, &mut App)>;

/// What a message action does when chosen.
fn run_action(
    action: ChatMessageAction,
    words: &str,
    row_id: Option<i64>,
    controls: &Controls,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    match (action, row_id) {
        (ChatMessageAction::Copy, _) => {
            cx.write_to_clipboard(ClipboardItem::new_string(words.to_owned()))
        }
        (ChatMessageAction::Retry, _) => controls(RowAction::Retry, window, cx),
        (ChatMessageAction::Rewind, Some(row)) => controls(RowAction::Rewind(row), window, cx),
        (ChatMessageAction::Branch, Some(row)) => controls(RowAction::Branch(row), window, cx),
        _ => {}
    }
}

/// The right-click rows of a whole message: the actions it offers (R7).
fn message_menu<E: InteractiveElement>(
    row: E,
    words: String,
    row_id: Option<i64>,
    offered: Vec<ChatMessageAction>,
    controls: &Controls,
) -> E {
    let controls = controls.clone();
    row.on_mouse_down(gpui::MouseButton::Right, move |event, window, cx| {
        let entries = offered
            .iter()
            .map(|&action| {
                let (words, controls) = (words.clone(), controls.clone());
                let label = match action {
                    ChatMessageAction::Copy => "Copy message",
                    action => chat_view::action_label(action),
                };
                theme::entry(chat_view::action_glyph(action), label, move |window, cx| {
                    run_action(action, &words, row_id, &controls, window, cx)
                })
            })
            .collect();
        theme::open_menu(event.position, entries, window, cx);
    })
}

/// A Copy button that answers "Copied" with a ✓ popping in for a moment; neutral, no tint.
fn copy_glyph(key: &SharedString, size: f32) -> AnyElement {
    if theme::is_copied(key) {
        theme::pop_in(
            theme::icon("check", size, theme::text()),
            SharedString::from(format!("{key}/copied")),
            theme::QUICK,
        )
        .into_any_element()
    } else {
        theme::icon("copy", size, theme::muted()).into_any_element()
    }
}

/// The owner's message's actions, left of its bubble while the pointer is over it: icon
/// buttons 28 high.
fn message_actions(
    scope: &SharedString,
    index: usize,
    words: String,
    row_id: Option<i64>,
    offered: &[ChatMessageAction],
    controls: &Controls,
) -> gpui::Div {
    let copy_key: SharedString = format!("msg-copy/{scope}/{index}").into();
    let copied = theme::is_copied(&copy_key);
    let buttons = offered.iter().enumerate().map(|(position, &action)| {
        let label = if action == ChatMessageAction::Copy && copied {
            "Copied"
        } else {
            chat_view::action_label(action)
        };
        let (words, controls, copy_key) = (words.clone(), controls.clone(), copy_key.clone());
        div()
            .id(("message-action", index * 8 + position))
            .role(gpui::Role::Button)
            .aria_label(label)
            .size(px(28.))
            .flex_none()
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .focusable()
            .tab_stop(true)
            .focus_visible(|style| style.border_2().border_color(theme::accent()))
            .cursor_pointer()
            .hover(|button| button.bg(theme::hover()))
            .active(|button| button.bg(theme::selected()))
            .on_mouse_down(gpui::MouseButton::Left, theme::keep_press)
            .tooltip(theme::tooltip(label))
            .child(if action == ChatMessageAction::Copy {
                copy_glyph(&copy_key, 14.)
            } else {
                theme::icon(chat_view::action_glyph(action), 14., theme::muted()).into_any_element()
            })
            .on_click(move |_, window, cx| {
                run_action(action, &words, row_id, &controls, window, cx);
                if action == ChatMessageAction::Copy {
                    theme::mark_copied(copy_key.clone(), window, cx);
                }
            })
    });
    div()
        .flex()
        .gap(px(2.))
        .when(!copied, |bar| {
            bar.invisible().group_hover("message", |bar| bar.visible())
        })
        .children(buttons)
}

/// The row under a turn's last reply once the turn is over (README §2 "Actions row"): Copy ·
/// Retry (the newest reply only) · Branch, icon and word, 28 high. Shown under the newest
/// reply; under older ones while the pointer is over them.
fn reply_actions(
    scope: &SharedString,
    index: usize,
    words: String,
    row_id: Option<i64>,
    offered: &[ChatMessageAction],
    newest: bool,
    controls: &Controls,
) -> gpui::Div {
    let copy_key: SharedString = format!("reply-copy/{scope}/{index}").into();
    let copied = theme::is_copied(&copy_key);
    let buttons = offered
        .iter()
        // Rewinding is for the owner's own messages.
        .filter(|action| **action != ChatMessageAction::Rewind)
        .enumerate()
        .map(|(position, &action)| {
            let word = if action == ChatMessageAction::Copy && copied {
                "Copied"
            } else {
                chat_view::action_short_label(action)
            };
            let (words, controls, copy_key) = (words.clone(), controls.clone(), copy_key.clone());
            div()
                .id(("reply-action", index * 8 + position))
                .role(gpui::Role::Button)
                .aria_label(chat_view::action_label(action))
                .h(px(28.))
                .px(px(8.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(5.))
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|button| button.bg(theme::hover()).text_color(theme::text()))
                .active(|button| button.bg(theme::selected()))
                .on_mouse_down(gpui::MouseButton::Left, theme::keep_press)
                .child(if action == ChatMessageAction::Copy {
                    copy_glyph(&copy_key, 13.)
                } else {
                    theme::icon(chat_view::action_glyph(action), 13., theme::muted())
                        .into_any_element()
                })
                .child(word)
                .on_click(move |_, window, cx| {
                    run_action(action, &words, row_id, &controls, window, cx);
                    if action == ChatMessageAction::Copy {
                        theme::mark_copied(copy_key.clone(), window, cx);
                    }
                })
        });
    div()
        .mt(px(-2.))
        .ml(px(-8.))
        .flex()
        .items_center()
        .gap(px(2.))
        .text_size(px(CAPTION_SIZE))
        .line_height(px(16.))
        .text_color(theme::muted())
        .when(!newest && !copied, |row| {
            row.invisible().group_hover("message", |row| row.visible())
        })
        .children(buttons)
}

/// How long a reasoning row has thought: still at it since `started`, or done after `took`.
/// Rows read from history know neither.
#[derive(Clone, Copy)]
struct Timing {
    streaming: bool,
    started: Option<Instant>,
    took: Option<Duration>,
}

/// A time in figures of one width, redrawn a few times a second while it shows, so a time
/// still running ticks whether or not anything else moves.
fn ticking(id: SharedString, text: String) -> AnyElement {
    theme::tabular(text)
        .flex_none()
        .with_animation(
            id,
            Animation::new(Duration::from_secs(1))
                .repeat()
                .with_max_fps(10.),
            |time, _| time,
        )
        .into_any_element()
}

/// Characters of reasoning read from its end for its latest line (the core reads 400).
const REASONING_TAIL_BYTES: usize = 1600;

/// The model's reasoning (README §2 Reasoning). While it streams: "Thinking" under a sweep of
/// light, the seconds, a chevron and only its newest line, faint and on one line, so the thread
/// never grows and shrinks. Done: "Thought for 2.8s". Opened: its words at the reasoning size
/// beside a 2 px ACCENT_LINE bar, no fill. They come in just after it is opened (`turning`),
/// never again on a later draw.
fn thought_view(
    at: At,
    text: &str,
    timing: Timing,
    open: bool,
    turning: bool,
    toggle: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    let streaming = timing.streaming;
    let key = format!("{}/{}/{}", at.scope, at.block.0, at.block.1);
    let label = chat_view::thought_label(streaming, timing.took);
    let latest = (streaming && !open).then(|| {
        let start = crate::text_mask::clamp_char_boundary(
            text,
            text.len().saturating_sub(REASONING_TAIL_BYTES),
        );
        latest_reasoning_line(text[start..].to_owned())
    });
    let header = div()
        .id(("thought", at.block.0))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_expanded(open)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.border_2().border_color(theme::accent()))
        .max_w_full()
        .min_h(px(26.))
        // The words line up with the reply; the hover reaches past them.
        .px(px(8.))
        .ml(px(-8.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .hover(|header| header.bg(theme::hover()))
        .child(
            div()
                .flex_none()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(if streaming {
                    theme::shimmer(SharedString::from(format!("thinking/{key}")), label)
                } else {
                    theme::tabular(label).into_any_element()
                }),
        )
        .children(timing.started.filter(|_| streaming).map(|started| {
            ticking(
                SharedString::from(format!("thinking-seconds/{key}")),
                chat_view::running_for(started.elapsed()),
            )
        }))
        .child(theme::disclosure(
            format!("thought-chevron/{key}"),
            open,
            turning,
            12.,
            theme::muted(),
        ))
        .children(latest.filter(|line| !line.is_empty()).map(|line| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(line)
        }))
        .on_click(move |_, window, cx| toggle(window, cx));
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .text_size(px(LABEL_SIZE))
        .line_height(px(LABEL_LINE))
        .text_color(theme::muted())
        .child(header)
        .when(open, |block| {
            let words = div()
                .w_full()
                .mt(px(4.))
                .mb(px(6.))
                .pl(px(12.))
                .border_l_2()
                .border_color(theme::accent_line())
                .text_size(px(LABEL_SIZE))
                .line_height(px(20.))
                .text_color(theme::muted())
                .child(select::text(at.clone(), text.to_owned(), Vec::new(), Vec::new()));
            let id = SharedString::from(format!("thought-open/{key}"));
            block.child(if turning {
                theme::arrive(words, id, theme::MOVE, theme::spring(), gpui::point(0., -5.))
            } else {
                theme::settled(id, words)
            })
        })
        .into_any_element()
}

/// Whether the newest message is out of sight below. GPUI's own check gives no answer while
/// any row is unmeasured, which in a long chat is nearly always: the rows far above are only
/// measured once scrolled to. So this looks at where the newest row is instead.
/// Whether enough of a row is on screen to read it (a prompt's card): as much as 48 px of it, or
/// all of a shorter one. A row not drawn on the last frame is not.
fn row_on_screen(list: &ListState, index: usize) -> bool {
    let Some(bounds) = list.bounds_for_item(index) else {
        return false;
    };
    let viewport = list.viewport_bounds();
    let top = bounds.top().max(viewport.top());
    let bottom = bounds.bottom().min(viewport.bottom());
    let shown = f32::from(bottom - top);
    shown >= f32::from(bounds.size.height).min(48.) && shown > 0.
}

pub fn away_from_end(list: &ListState) -> bool {
    if let Some(at_end) = list.is_scrolled_to_end() {
        return !at_end;
    }
    let count = list.item_count();
    let viewport = list.viewport_bounds();
    if count == 0 || viewport.size.height <= px(0.) {
        return false;
    }
    let top = list.logical_scroll_top().item_ix;
    // Held at the end (new rows follow it until they are measured).
    if top >= count {
        return false;
    }
    // Rows below the screen are unmeasured until scrolled to, so the newest row's place is
    // known only when it is near.
    match list.bounds_for_item(count - 1) {
        Some(bounds) => bounds.bottom() > viewport.bottom() + px(24.),
        None => true,
    }
}

fn file_cards(
    files: &[TranscriptFile],
    expanded: bool,
    media_ctx: MediaContext<'_>,
    cx: &App,
    on_action: impl Fn(RowAction, &mut gpui::Window, &mut App) + 'static,
) -> Vec<AnyElement> {
    if files.is_empty() {
        return Vec::new();
    }
    let on_action = Rc::new(on_action);
    let card = |index: usize, entry: &TranscriptFile, grid: bool, pair_ratio: Option<f32>, more: usize| {
        let on_action = on_action.clone();
        let entry = entry.clone();
        if let Some(local) = &entry.local {
            if crate::media::inline(&entry.file) {
                let media = crate::media::get(cx, &MediaKey::Local(local.clone()));
                if !matches!(media, Some(crate::media::Media::Failed)) {
                    return media_card(index, entry, media, grid, pair_ratio, more, on_action);
                }
            }
            return file_card_row(index, entry, "Open", true, on_action);
        }
        match classify_remote(&entry.file.path) {
            RemoteFileAction::GatewayPath => {
                if crate::media::inline(&entry.file)
                    && let Some(resolved) = resolve_gateway_path(&entry.file.path, media_ctx.cwd)
                {
                    let key = MediaKey::Gateway {
                        gateway: media_ctx.gateway.to_owned(),
                        path: resolved,
                    };
                    let media = crate::media::get(cx, &key);
                    if !matches!(media, Some(crate::media::Media::Failed)) {
                        return media_card(index, entry, media, grid, pair_ratio, more, on_action);
                    }
                }
                if crate::preview_model::is_previewable_card_file(&entry.file.path) {
                    preview_file_card_row(index, entry, on_action)
                } else {
                    file_card_row(index, entry, "Save…", true, on_action)
                }
            }
            RemoteFileAction::ExternalBrowser => {
                file_card_row(index, entry, "Open", true, on_action)
            }
            RemoteFileAction::Blocked => file_card_row(index, entry, "Blocked", false, on_action),
        }
    };
    let images: Vec<_> = files
        .iter()
        .enumerate()
        // A missing thumbnail must never hide the action that reveals the rest.
        .filter_map(|(index, f)| {
            if f.file.kind != hermes_core::MessageFileKind::Image {
                return None;
            }
            let key = if let Some(local) = &f.local {
                MediaKey::Local(local.clone())
            } else if let Some(path) = resolve_gateway_path(&f.file.path, media_ctx.cwd) {
                MediaKey::Gateway { gateway: media_ctx.gateway.to_owned(), path }
            } else {
                return None;
            };
            match crate::media::get(cx, &key) {
                Some(crate::media::Media::Ready(preview)) => {
                    Some((index, f, preview.width, preview.height))
                }
                _ => None,
            }
        })
        .collect();
    let mut out = vec![];
    for (i, entry) in files.iter().enumerate() {
        if images.len() < 2 || !images.iter().any(|(index, _, _, _)| *index == i) {
            out.push(card(i, entry, false, None, 0));
        } else if i == images[0].0 {
            for pair in images.chunks(2).take(if expanded { usize::MAX } else { 1 }) {
                let pair_ratio = if pair.len() == 2 {
                    Some(hermes_core::media_pair_ratio(
                        pair[0].2 as f64,
                        pair[0].3 as f64,
                        pair[1].2 as f64,
                        pair[1].3 as f64,
                    ) as f32)
                } else {
                    None
                };
                let mut row = div().w(px(440.)).max_w_full().flex().gap(px(6.));
                for &(index, file, _, _) in pair {
                    let more = if !expanded && index == images[1].0 {
                        images.len() - 2
                    } else {
                        0
                    };
                    row = row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(card(index, file, true, pair_ratio, more)),
                    );
                }
                out.push(row.into_any_element());
            }
        }
    }
    out
}

/// Compact fallback for files without a picture or page preview.
fn file_card_shell(name: &str) -> gpui::Div {
    let kind = std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_uppercase)
        .unwrap_or_else(|| "File".into());
    div()
        .w(px(320.))
        .max_w_full()
        .pl(px(8.))
        .pr(px(12.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface())
        .text_size(px(LABEL_SIZE))
        .line_height(px(17.))
        .child(
            div()
                .size(px(32.))
                .flex_none()
                .rounded(px(8.))
                .bg(theme::surface_alt())
                .flex()
                .items_center()
                .justify_center()
                .child(theme::icon("file-text", 16., theme::muted())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(name.to_owned()),
                )
                .child(
                    div()
                        .text_size(px(CAPTION_SIZE))
                        .text_color(theme::muted())
                        .child(kind),
                ),
        )
}

fn file_card(
    index: usize,
    entry: &TranscriptFile,
    actions: Vec<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    file_card_shell(&entry.file.name)
        .id(("message-file", index))
        .children(actions)
}

/// What a file card offers: TEXT, underlined, or FAINT when it cannot be done.
fn file_link(
    id: (&'static str, usize),
    label: &'static str,
    interactive: bool,
    run: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_none()
        .text_color(if interactive {
            theme::text()
        } else {
            theme::faint()
        })
        .when(interactive, |link| {
            link.underline()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    run(window, cx)
                })
        })
        .child(label)
        .into_any_element()
}

fn preview_file_card_row(
    index: usize,
    entry: TranscriptFile,
    on_action: Rc<dyn Fn(RowAction, &mut gpui::Window, &mut App)>,
) -> AnyElement {
    let (preview_entry, download_entry) = (entry.clone(), entry.clone());
    let (preview, download) = (on_action.clone(), on_action);
    file_card(
        index,
        &entry,
        vec![
            file_link(("message-file-preview", index), "Preview", true, move |window, cx| {
                preview(RowAction::PreviewFile(preview_entry.clone()), window, cx)
            }),
            file_link(("message-file-download", index), "Save…", true, move |window, cx| {
                download(RowAction::OpenFile(download_entry.clone()), window, cx)
            }),
        ],
    )
    .into_any_element()
}

fn file_card_row(
    index: usize,
    entry: TranscriptFile,
    label: &'static str,
    interactive: bool,
    on_action: Rc<dyn Fn(RowAction, &mut gpui::Window, &mut App)>,
) -> AnyElement {
    let opened = entry.clone();
    file_card(
        index,
        &entry,
        vec![file_link(
            ("message-file-open", index),
            label,
            interactive,
            move |window, cx| on_action(RowAction::OpenFile(opened.clone()), window, cx),
        )],
    )
    .into_any_element()
}

/// A picture drawn at its size within the chat column, or a video's first frame with a play
/// mark. Clicking opens the picture in the viewer or plays the video; the line under it names
/// the file and saves it.
fn media_card(
    index: usize,
    entry: TranscriptFile,
    media: Option<crate::media::Media>,
    grid: bool,
    pair_ratio: Option<f32>,
    more: usize,
    on_action: Rc<dyn Fn(RowAction, &mut gpui::Window, &mut App)>,
) -> AnyElement {
    use crate::media::{MAX_HEIGHT, MAX_WIDTH, Media, fit};
    let video = entry.file.kind == hermes_core::MessageFileKind::Video;
    let frame = div()
        .id(("message-media", index))
        .debug_selector(move || format!("message-media-frame-{index}"))
        .relative()
        .flex_none()
        .overflow_hidden()
        .rounded(px(14.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface_alt());
    let mut detail = entry
        .file
        .name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_uppercase())
        .unwrap_or_default();
    let mut card_max_width = MAX_WIDTH.min(320.);
    let frame = match media {
        Some(Media::Ready(preview)) => {
            let (width, height) = fit(preview.width, preview.height);
            card_max_width = width;
            detail.push_str(&format!(
                " · {}",
                crate::kanban_model::format_attachment_size(preview.bytes)
            ));
            let ratio = pair_ratio.unwrap_or_else(|| width / height);
            let pdf = preview.pages.is_some();
            let tall = !pdf
                && preview.height > 0.
                && preview.width > 0.
                && preview.width < preview.height * hermes_core::MEDIA_PREVIEW_MIN_RATIO as f32;
            let contain = pdf
                || hermes_core::media_preview_uses_contain(
                    preview.width as f64,
                    preview.height as f64,
                    ratio as f64,
                );
            let badge = if more > 0 {
                Some(format!("+{more}"))
            } else if let Some(n) = preview.pages {
                Some(format!("{n} {}", if n == 1 { "page" } else { "pages" }))
            } else if tall && !grid {
                Some(format!("{} × {}", preview.width, preview.height))
            } else {
                None
            };
            let shown = entry.clone();
            let show = on_action.clone();
            // Fill the card wrapper's already-clamped width so Taffy derives flex_basis from the
            // actual column width rather than an unclamped 440 pt size.
            frame
                .w_full()
                .aspect_ratio(ratio)
                .cursor_pointer()
                .child(
                    gpui::img(preview.picture.clone())
                        .id(("message-media-img", index))
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .when(tall && !contain, |img| {
                            img.aspect_ratio(preview.width / preview.height)
                        })
                        .when(!tall || contain, |img| img.h_full())
                        .object_fit(if contain {
                            gpui::ObjectFit::Contain
                        } else {
                            gpui::ObjectFit::Cover
                        }),
                )
                .when(tall, |frame| {
                    frame.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(64.))
                            .bg(gpui::linear_gradient(
                                180.,
                                gpui::linear_color_stop(gpui::rgba(0), 0.),
                                gpui::linear_color_stop(gpui::rgba(0x00000088), 1.),
                            )),
                    )
                })
                .when_some(badge, |frame, label| {
                    frame.child(
                        div()
                            .absolute()
                            .bottom_2()
                            .right_2()
                            .rounded_md()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(gpui::rgb(0xffffff))
                            .bg(gpui::rgba(0x00000099))
                            .child(label),
                    )
                })
                .when(video, |frame| {
                    frame.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(52.))
                                    .rounded_full()
                                    .bg(gpui::rgba(0x000000a0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(theme::icon("play", 22., gpui::rgb(0xffffff))),
                            ),
                    )
                })
                .on_click(move |_, window, cx| {
                    show(
                        if more > 0 {
                            RowAction::ExpandPictures
                        } else if pdf {
                            RowAction::PreviewFile(shown.clone())
                        } else {
                            RowAction::ShowMedia(shown.clone())
                        },
                        window,
                        cx,
                    )
                })
        }
        _ => frame
            .w_full()
            .h(px(MAX_HEIGHT.min(180.)))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .text_xs()
            .text_color(theme::muted())
            .child(theme::icon(
                if video { "play" } else { "image" },
                20.,
                theme::muted(),
            ))
            .child(format!(
                "Loading {}…",
                if video { "video" } else { "picture" }
            )),
    };
    let is_local = entry.local.is_some();
    let name = entry.file.name.clone();
    let preview_btn = (!is_local && !video).then(|| {
        let entry = entry.clone();
        let on_action = on_action.clone();
        div()
            .id(("message-media-preview", index))
            .cursor_pointer()
            .text_color(theme::accent())
            .underline()
            .child("Open")
            .on_click(move |_, window, cx| {
                on_action(RowAction::PreviewFile(entry.clone()), window, cx)
            })
    });
    let save = {
        let entry = entry.clone();
        div()
            .id(("message-media-save", index))
            .cursor_pointer()
            .text_color(theme::accent())
            .underline()
            .child("Save…")
            .on_click(move |_, window, cx| {
                on_action(RowAction::OpenFile(entry.clone()), window, cx)
            })
    };
    let card = div()
        .debug_selector(move || format!("message-media-card-{index}"))
        .flex()
        .flex_col()
        .gap_1();
    let card = if grid {
        card.w_full()
    } else {
        card.w(px(card_max_width)).max_w_full()
    };
    card
        .child(frame)
        .child(
            div()
                .debug_selector(move || format!("message-media-caption-{index}"))
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(theme::muted())
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(format!("{name} · {detail}")),
                )
                .children(preview_btn)
                .when(!is_local, |line| line.child(save)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_prompt_takes_the_place_held_for_it_and_no_row_moves() {
        let mut chat = Transcript::new();
        chat.finish_turn(Some("earlier".into()));
        chat.start_stream();
        call(&mut chat, "t1", false);
        chat.append_text("on ".into());
        let tool = chat.active_tools[0];
        let reply = chat.active_reply.unwrap();
        chat.peer_prompt(
            "phone",
            "[User sent an image: /c/img/photo.jpg]\nlook".into(),
        );
        assert_eq!(chat.active_tools, [tool]);
        assert_eq!(chat.active_reply, Some(reply));
        assert!(chat.first_of_turn(tool));
        let media = chat.media(tool - 1);
        assert_eq!(media.len(), 1);
        assert!(media[0].local.is_none());
        chat.append_text("it".into());
        chat.finish_turn(Some("on it".into()));
        assert_eq!(
            chat.said(),
            ["assistant: earlier", "user: look", "assistant: on it"]
        );
    }

    #[test]
    fn a_deferred_prompt_fills_only_its_own_turn_even_after_completion() {
        let mut chat = Transcript::new();
        let optimistic = chat.push_user("continue".into(), &[]);
        chat.start_stream();
        chat.defer_prompt("phone");
        chat.finish_turn(Some("first".into()));
        chat.start_stream();
        chat.append_text("second".into());
        assert!(chat.remove_optimistic_user(optimistic));
        chat.peer_prompt("phone", "continue".into());
        chat.peer_prompt("tablet", "continue".into());
        assert_eq!(
            chat.said(),
            [
                "user: continue",
                "assistant: first",
                "user: continue",
                "assistant: second"
            ]
        );
        chat.load(Vec::new());
        assert!(chat.said().is_empty());
        assert!(chat.peer_at.is_none());
    }

    #[test]
    fn an_unprompted_turn_never_claims_the_next_prompt() {
        let mut chat = Transcript::new();
        chat.start_stream();
        chat.append_text("task report".into());
        chat.finish_turn(None);
        chat.peer_prompt("p", "thanks".into());
        chat.start_stream();
        chat.finish_turn(Some("done".into()));
        assert_eq!(
            chat.said(),
            ["assistant: task report", "user: thanks", "assistant: done"]
        );
    }

    #[test]
    fn the_gateways_own_turns_are_not_the_owners() {
        let typed = |role: &str, kind: &str, text: &str| TranscriptMessage {
            role: role.into(),
            text: text.into(),
            reasoning: None,
            tool_name: None,
            tool_call_id: None,
            tool_args: None,
            timestamp: None,
            row_id: None,
            display_kind: Some(kind.into()),
            tool_context: None,
            inline_diff: None,
        };
        assert!(Row::from_history(typed("user", "hidden", "[System: retry]")).is_empty());
        assert!(matches!(
            &Row::from_history(typed("user", "compaction", "summary"))[..],
            [Row::Notice { .. }]
        ));
        assert!(matches!(
            &Row::from_history(typed(
                "assistant",
                "failed_turn",
                "Your request was not processed."
            ))[..],
            [Row::GatewayNotice { .. }]
        ));
        let row = |text: &str| TranscriptMessage {
            role: "user".into(),
            text: text.into(),
            reasoning: None,
            tool_name: None,
            tool_call_id: None,
            tool_args: None,
            timestamp: None,
            row_id: Some(7),
            display_kind: None,
            tool_context: None,
            inline_diff: None,
        };
        let rows = Row::from_history(row("[Cron delivery: Signup watch]\n**Approve:**\n- 9318"));
        let [
            Row::Assistant {
                markdown,
                row_id,
                cron,
                ..
            },
        ] = &rows[..]
        else {
            panic!("expected one report row");
        };
        assert_eq!(markdown, "**Approve:**\n- 9318");
        assert_eq!((*row_id, cron.as_deref()), (Some(7), Some("Signup watch")));
        assert!(matches!(
            &Row::from_history(row("hi"))[..],
            [Row::User { .. }]
        ));
        let notice = "[IMPORTANT: Background process p1 completed normally (exit code 0).\nCommand: make\nOutput:\n]\n\n\
                      [INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user.]";
        let [Row::GatewayNotice { title, details, .. }] = &Row::from_history(row(notice))[..]
        else {
            panic!("expected one notice row");
        };
        assert_eq!(
            (title.as_ref(), details.as_ref()),
            (
                "Background process p1 completed normally (exit code 0)",
                "Command: make"
            )
        );
    }

    #[test]
    fn approval_replays_do_not_reopen_settled_cards() {
        let mut chat = Transcript::new();
        let mut prompt = ApprovalPrompt {
            prompt_id: "approval-1".into(),
            execution_generation: Some(1),
            command: "pwd".into(),
            description: String::new(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        };
        assert!(chat.add_approval(prompt.clone()));
        assert_eq!(chat.approval_id(0, Choice::Once), Some("approval-1"));
        assert_eq!(chat.approval_id(0, Choice::Always), None);
        chat.answer_approval(0, &chat.approval_target(0).unwrap(), Choice::Once, Err(hermes_core::HermesError::Connection { message: "closed".into() }));
        assert!(chat.approval_id(0, Choice::Once).is_some());
        chat.settle_prompt("approval-1");
        prompt.replayed = true;
        assert!(!chat.add_approval(prompt.clone()));
        assert!(chat.approval_id(0, Choice::Deny).is_none());
        assert_eq!(chat.rows.len(), 1);

        prompt.execution_generation = Some(2);
        assert!(chat.add_approval(prompt));
        assert!(chat.approval_id(0, Choice::Once).is_none());
        assert_eq!(chat.approval_id(1, Choice::Once), Some("approval-1"));
    }

    #[test]
    fn streamed_segments_keep_their_order_around_tool_calls() {
        let mut chat = Transcript::new();
        chat.append_text("Checking the files.".into());
        chat.start_tool(
            "tool-1".into(),
            "terminal".into(),
            r#"{"command":"pwd"}"#.into(),
            None,
            None,
        );
        chat.complete_tool(
            "tool-1".into(),
            "terminal".into(),
            r#"{"exit_code":0,"output":"/workspace"}"#.into(),
            None,
            None,
            None,
        );
        chat.append_text("Found ".into());
        chat.append_text("`/workspace`.".into());
        chat.finish_turn(Some("Checking the files. Found `/workspace`.".into()));

        let [
            Row::Assistant {
                markdown: before, ..
            },
            Row::Tool(tool),
            Row::Assistant {
                markdown: after, ..
            },
        ] = &chat.rows[..]
        else {
            panic!("expected text, tool, and final streamed text in order");
        };
        assert_eq!(before, "Checking the files.");
        assert_eq!(tool.presentation.output.as_deref(), Some("/workspace"));
        assert!(!tool.running);
        assert_eq!(after, "Found `/workspace`.");
    }

    /// A reply as the gateway stored it (state.db, a history load).
    const STORED_REPLY: &str =
        include_str!("../../../core/tests/fixtures/streamed-reply-stored.md");

    /// `text` streamed with no delta that was only newlines: the gateway sends none while no
    /// viewer has taken a delta (`agent/stream_delivery.py` `_fire_stream_delta`).
    fn stream_without_newlines(chat: &mut Transcript, text: &str) {
        for delta in text.split('\n').filter(|delta| !delta.is_empty()) {
            chat.append_text(delta.into());
        }
    }

    fn assistant_text(chat: &Transcript, index: usize) -> &str {
        let Some(Row::Assistant { markdown, .. }) = chat.rows.get(index) else {
            panic!("expected a reply at {index}");
        };
        markdown
    }

    /// The paragraph, two-item list, paragraph and seven-row table of `STORED_REPLY`.
    fn assert_list_and_table(markdown: &str) {
        let blocks = markdown::parse(markdown);
        let [
            markdown::Block::Text(_),
            markdown::Block::Text(first),
            markdown::Block::Text(second),
            markdown::Block::Text(_),
            markdown::Block::Table(rows, _),
            markdown::Block::Text(_),
        ] = &blocks[..]
        else {
            panic!("expected a list and a table, got {} blocks", blocks.len());
        };
        assert!(
            first.text().starts_with("• Text conflicts:"),
            "{}",
            first.text()
        );
        assert!(
            second.text().starts_with("• Hidden break:"),
            "{}",
            second.text()
        );
        assert_eq!(rows.len(), 7);
    }

    #[test]
    fn a_reply_streamed_without_its_newlines_reads_as_stored_when_the_turn_ends() {
        let mut chat = Transcript::new();
        let stored = STORED_REPLY.trim();
        stream_without_newlines(&mut chat, stored);
        let broken = markdown::parse(assistant_text(&chat, 0));
        assert!(
            !broken
                .iter()
                .any(|block| matches!(block, markdown::Block::Table(..)))
        );
        // A provider that sends its reasoning only at the end: it comes first (`window.rs`).
        chat.append_reasoning("available", "Checked the merge.".into());
        chat.finish_turn(Some(stored.into()));
        assert_eq!(assistant_text(&chat, 0), stored);
        assert!(matches!(chat.rows[1], Row::Thought { .. }));
        assert_list_and_table(assistant_text(&chat, 0));
    }

    #[test]
    fn interim_tools_and_final_repair_each_segment_and_repeat_none() {
        let mut chat = Transcript::new();
        let interim = "Checking the merge request first:\n\n- the conflicts\n- the checks";
        stream_without_newlines(&mut chat, interim);
        // The gateway counted none of those deltas as streamed, so it says the interim was not.
        chat.finish_segment(interim.into(), false);
        chat.start_tool("t1".into(), "terminal".into(), "{}".into(), None, None);
        chat.complete_tool(
            "t1".into(),
            "terminal".into(),
            "{}".into(),
            None,
            None,
            None,
        );
        // The first text after a tool round opens with the gateway's paragraph break.
        let stored = STORED_REPLY.trim();
        let (first, rest) = stored.split_once('\n').unwrap();
        chat.append_text(format!("\n\n{first}"));
        stream_without_newlines(&mut chat, rest);
        chat.finish_turn(Some(stored.into()));
        assert_eq!(chat.rows.len(), 3);
        assert_eq!(assistant_text(&chat, 0), interim);
        assert!(matches!(chat.rows[1], Row::Tool(_)));
        assert_eq!(assistant_text(&chat, 2), format!("\n\n{stored}"));
        assert_list_and_table(assistant_text(&chat, 2));
    }

    #[test]
    fn turn_failure_after_tool_keeps_safety_copy() {
        let mut chat = Transcript::new();
        chat.append_text("Looking.".into());
        chat.start_tool("t".into(), "shell".into(), "{}".into(), None, None);
        let safety = "This turn did not complete. Some actions may already have run; verify their effects before resending.";
        chat.finish_completion(Some(safety.into()), true);
        assert_eq!(assistant_text(&chat, 0), "Looking.");
        assert_eq!(assistant_text(&chat, 2), safety);
    }

    #[test]
    fn gateway_text_with_other_words_leaves_the_streamed_reply_alone() {
        let mut chat = Transcript::new();
        chat.append_text("Looking.".into());
        chat.finish_segment("Something else.".into(), false);
        chat.append_text("Done.".into());
        chat.finish_turn(Some("Done, and more.".into()));
        assert_eq!(
            (0..chat.rows.len())
                .map(|i| assistant_text(&chat, i))
                .collect::<Vec<_>>(),
            ["Looking.", "Something else.", "Done."]
        );
    }

    #[test]
    fn long_streaming_reply_throttles_reparse_and_flushes_on_finish() {
        let mut chat = Transcript::new();
        let big = "a".repeat(STREAM_REPARSE_THRESHOLD + 64);
        chat.append_text(big.clone());
        if let Row::Assistant {
            markdown, rendered, ..
        } = &chat.rows[0]
        {
            ensure_assistant_rendered(markdown, rendered);
            assert_eq!(rendered.borrow().as_ref().unwrap().parsed_len, big.len());
        }
        // Immediate delta within 40 ms keeps cached blocks instead of reparsing whole reply.
        assert!(
            chat.append_text(" **tail**".into()),
            "throttled delta should request a deferred reparse flush"
        );
        if let Row::Assistant { rendered, .. } = &chat.rows[0] {
            assert!(
                rendered.borrow().is_some(),
                "streaming delta within throttle interval should reuse cached Markdown"
            );
        }
        // Deferred flush invalidates the stale cache so a quiet mid-reply tail formats cleanly.
        assert!(chat.flush_throttled_reply());
        assert!(!chat.flush_throttled_reply());
        if let Row::Assistant {
            markdown, rendered, ..
        } = &chat.rows[0]
        {
            assert!(rendered.borrow().is_none());
            ensure_assistant_rendered(markdown, rendered);
            assert_eq!(rendered.borrow().as_ref().unwrap().parsed_len, markdown.len());
        }
        // Another throttled delta followed by finish_turn flushes the cache.
        assert!(chat.append_text(" end".into()));
        chat.finish_turn(None);
        if let Row::Assistant { rendered, .. } = &chat.rows[0] {
            assert!(
                rendered.borrow().is_none(),
                "finish_turn must flush throttled Markdown cache"
            );
        }
    }

    #[gpui::test]
    fn streaming_tail_uses_markdown_block_stride_after_tables_and_paragraphs(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut chat = Transcript::new();
        let table_and_para = format!(
            "| A | B |\n| - | - |\n| 1 | 2 |\n\n{}\n\nSecond paragraph.",
            "x".repeat(STREAM_REPARSE_THRESHOLD)
        );
        chat.append_text(table_and_para);
        if let Row::Assistant {
            markdown, rendered, ..
        } = &chat.rows[0]
        {
            ensure_assistant_rendered(markdown, rendered);
        }
        assert!(chat.append_text("\n\nStreaming tail".into()));

        // Exercise the real `Transcript::render_row` -> `markdown::render` -> `select::text`/
        // `select::cell_text` path and inspect the actual BlockKeys emitted for the row.
        let (_, blocks) = cx.update(|cx| {
            crate::select::record_rendered_blocks(|| {
                chat.render_row(
                    0,
                    false,
                    false,
                    false,
                    MediaContext {
                        gateway: "gw-1",
                        cwd: None,
                    },
                    None,
                    cx,
                    |_, _, _| {},
                )
            })
        });

        let keys: Vec<select::BlockKey> = blocks.iter().map(|(key, _)| *key).collect();
        let texts: Vec<&str> = blocks.iter().map(|(_, text)| text.as_str()).collect();
        assert!(
            texts.contains(&"A") && texts.contains(&"2") && texts.contains(&"Second paragraph."),
            "expected rendered table cells and paragraph in emitted blocks: {texts:?}"
        );
        assert_eq!(
            texts.last().copied().map(str::trim),
            Some("Streaming tail"),
            "streaming tail must render last in reading order: {texts:?}"
        );

        // Keys must strictly increase in reading order (guaranteeing unique AccessKit IDs too).
        for pair in keys.windows(2) {
            assert!(
                pair[0] < pair[1],
                "emitted selection/AccessKit keys must strictly increase: {:?} vs {:?} (all: {:?})",
                pair[0],
                pair[1],
                blocks
            );
        }
    }

    fn full_scan_waiting(chat: &Transcript) -> usize {
        chat.rows
            .iter()
            .filter(|row| match row {
                Row::Approval(card) => card.is_open(),
                Row::Clarify(card) => card.is_open(),
                Row::Secure(card) => !card.closed,
                _ => false,
            })
            .count()
    }

    #[test]
    fn waiting_counter_tracks_prompt_lifecycle_without_scanning_rows() {
        let mut chat = Transcript::new();
        for i in 0..200 {
            chat.push_notice(format!("msg {i}"), NoticeLevel::Info);
        }
        assert_eq!(chat.waiting(), 0);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        let mut approval = ApprovalPrompt {
            prompt_id: "ap-1".into(),
            execution_generation: Some(1),
            command: "rm -rf /tmp/x".into(),
            description: "test".into(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        };
        assert!(chat.add_approval(approval.clone()));
        assert_eq!(chat.waiting(), 1);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        // Duplicate same generation is ignored.
        assert!(!chat.add_approval(approval.clone()));
        assert_eq!(chat.waiting(), 1);

        // New generation replaces the open row in place: net waiting stays 1.
        approval.execution_generation = Some(2);
        assert!(chat.add_approval(approval));
        assert_eq!(chat.waiting(), 1);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        // Add a secure prompt (waiting -> 2), duplicate ignored.
        let make_secret = || {
            secure::Prompt::Secret(hermes_core::models::SecretPrompt {
                request_id: "sec-1".into(),
                prompt: "API key".into(),
                env_var: "OPENAI_API_KEY".into(),
                replayed: false,
            })
        };
        assert!(chat.add_secure(make_secret()));
        assert!(!chat.add_secure(make_secret()));
        assert_eq!(chat.waiting(), 2);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        // Failed answer leaves secure prompt open; resolved answer closes it.
        let sec_row = chat.secure_rows["sec-1"];
        chat.secure_answered(sec_row, Err("denied".into()));
        assert_eq!(chat.waiting(), 2);
        chat.secure_answered(sec_row, Ok(()));
        assert_eq!(chat.waiting(), 1);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        // Settling the approval closes it; repeated settle is idempotent.
        chat.settle_prompt("ap-1");
        chat.settle_prompt("ap-1");
        assert_eq!(chat.waiting(), 0);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));

        // Re-adding an approval and calling `load` resets waiting back to 0.
        assert!(chat.add_approval(ApprovalPrompt {
            prompt_id: "ap-2".into(),
            execution_generation: Some(1),
            command: "ls".into(),
            description: "list".into(),
            choices: vec!["once".into()],
            replayed: false,
        }));
        assert_eq!(chat.waiting(), 1);
        chat.load(Vec::new());
        assert_eq!(chat.waiting(), 0);
        assert_eq!(chat.waiting(), full_scan_waiting(&chat));
    }

    #[test]
    fn completed_tool_keeps_its_header_without_another_loading_row() {
        let mut chat = Transcript::new();
        assert!(chat.wants_typing(true));
        chat.start_tool("t".into(), "terminal".into(), "{}".into(), None, None);
        chat.complete_tool("t".into(), "terminal".into(), "{}".into(), None, None, None);
        assert!(chat.first_of_turn(0));
        assert!(!chat.wants_typing(true));
        chat.append_text("Done.".into());
        assert!(!chat.first_of_turn(1));
    }

    #[test]
    fn reasoning_counts_from_the_thinking_row_and_keeps_how_long_it_took() {
        let mut chat = Transcript::new();
        chat.set_typing(true);
        let since = Instant::now() - Duration::from_secs(2);
        chat.typing_since = Some(since);
        chat.append_reasoning("delta", "Checking the router log.".into());
        let Row::Thought { started, took, .. } = &chat.rows[0] else {
            panic!("expected a reasoning row");
        };
        assert_eq!(*started, Some(since));
        assert!(took.is_none(), "still thinking");
        chat.append_text("It dropped at 02:14.".into());
        let Row::Thought {
            streaming, took, ..
        } = &chat.rows[0]
        else {
            panic!("expected a reasoning row");
        };
        assert!(!streaming);
        let took = took.expect("measured once done");
        assert!(took >= Duration::from_secs(2));
        assert!(chat_view::thought_label(false, Some(took)).starts_with("Thought for 2."));
        // The "Thinking" row's start goes with it.
        chat.set_typing(false);
        assert!(chat.typing_since.is_none());
    }

    #[test]
    fn opening_a_thought_brings_its_words_in_once() {
        let mut chat = Transcript::new();
        chat.append_reasoning("delta", "Checking the log.".into());
        // Whether its words would come in on this draw.
        let arriving = |chat: &Transcript| match &chat.rows[0] {
            Row::Thought { toggled, .. } => {
                crate::motion::unfolding(toggled.map(|at| at.elapsed()))
            }
            _ => panic!("expected a reasoning row"),
        };
        // Never opened: drawn as it is.
        assert!(!arriving(&chat));
        chat.toggle_thought(0);
        assert!(arriving(&chat));
        // Drawn again later (scrolled back, chat reopened): no second arrival.
        if let Row::Thought { toggled, .. } = &mut chat.rows[0] {
            *toggled = Some(Instant::now() - Duration::from_millis(theme::MOVE));
        }
        assert!(!arriving(&chat));
    }

    /// The byte where each piece still fading in starts.
    fn fresh_starts(chat: &Transcript) -> Vec<usize> {
        let Row::Assistant { fresh, .. } = &chat.rows[0] else {
            panic!("expected a reply");
        };
        fresh.iter().map(|(start, _)| *start).collect()
    }

    #[test]
    fn streamed_chunks_are_kept_only_while_they_fade_in() {
        let mut chat = Transcript::new();
        chat.append_text("Pin ".into());
        chat.append_text("wlan1".into());
        // The first piece arrives with its row; the second fades from where it starts.
        assert_eq!(fresh_starts(&chat), vec![4]);
        if let Row::Assistant { fresh, .. } = &mut chat.rows[0] {
            fresh[0].1 = Instant::now() - Duration::from_millis(theme::WORD + 1);
        }
        chat.append_text(" to 36".into());
        assert_eq!(fresh_starts(&chat), vec![9]);
    }

    #[test]
    fn a_blank_line_or_a_closing_mark_streamed_in_fades_nothing_already_shown() {
        let mut chat = Transcript::new();
        chat.append_text("It is **".into());
        chat.append_text("bold".into());
        chat.append_text("**".into());
        chat.append_text("\n\n".into());
        // Only "bold" is a piece to fade; the closing marks and the blank line are not.
        assert_eq!(fresh_starts(&chat), vec![8]);
        let Row::Assistant {
            markdown, fresh, ..
        } = &chat.rows[0]
        else {
            panic!("expected a reply");
        };
        let fading: Vec<(usize, f32)> = fresh.iter().map(|(start, _)| (*start, 0.5)).collect();
        // "bold" fades where it shows; "It is " does not fade again.
        assert_eq!(
            crate::motion::fading_tail("It is bold", markdown, &fading),
            vec![(6..10, 0.5)]
        );
    }

    #[test]
    fn a_tool_finishing_live_pops_its_check_but_one_from_before_does_not() {
        let mut chat = Transcript::new();
        chat.start_tool("t1".into(), "terminal".into(), "{}".into(), None, None);
        chat.complete_tool(
            "t1".into(),
            "terminal".into(),
            "{}".into(),
            None,
            Some(0.8),
            None,
        );
        // A result for a call that began before this window attached.
        chat.complete_tool(
            "t0".into(),
            "terminal".into(),
            "{}".into(),
            None,
            None,
            None,
        );
        let [Row::Tool(live), Row::Tool(earlier)] = &chat.rows[..] else {
            panic!("expected two tools");
        };
        // Just finished live: the ✓ is popping. Finished before the window saw it: it rests.
        assert!(live.check_pop(false).is_some());
        assert!(live.check_pop(true).is_some());
        assert!(earlier.check_pop(false).is_none());
        assert!(!live.unfolding() && !earlier.unfolding());
        // Once the pop is over, drawing the row again (scrolled back, chat reopened) shows a
        // resting ✓ rather than popping it again.
        if let Row::Tool(live) = &mut chat.rows[0] {
            live.finished = Some(Instant::now() - Duration::from_millis(theme::QUICK + 1));
        }
        let Row::Tool(live) = &chat.rows[0] else {
            panic!("expected a tool");
        };
        assert!(live.check_pop(false).is_none());
        // Opening it unfolds now, and only for `MOVE`.
        chat.toggle_tool(0);
        let Row::Tool(live) = &chat.rows[0] else {
            panic!("expected a tool");
        };
        assert!(live.expanded && live.unfolding());
        if let Row::Tool(live) = &mut chat.rows[0] {
            live.toggled = Some(Instant::now() - Duration::from_millis(theme::MOVE));
        }
        let Row::Tool(live) = &chat.rows[0] else {
            panic!("expected a tool");
        };
        assert!(live.expanded && !live.unfolding());
    }

    fn call(chat: &mut Transcript, id: &str, finish: bool) {
        chat.start_tool(
            id.into(),
            "terminal".into(),
            r#"{"command":"ls"}"#.into(),
            None,
            None,
        );
        if finish {
            chat.complete_tool(
                id.into(),
                "terminal".into(),
                r#"{"exit_code":0,"output":"ok"}"#.into(),
                None,
                Some(0.4),
                None,
            );
        }
    }

    #[test]
    fn consecutive_calls_draw_once_as_a_run_and_a_thought_between_joins_it() {
        let mut chat = Transcript::new();
        chat.push_user("Why does it drop?".into(), &[]);
        call(&mut chat, "t1", true);
        // A lone call is its own card.
        assert_eq!(chat.grouping.run(1), None);
        chat.append_reasoning("delta", "Next, the survey.".into());
        // Held after the call: its own row until another call follows.
        assert!(!chat.grouping.is_inside_run(2));
        call(&mut chat, "t2", false);
        assert_eq!(chat.grouping.run(1), Some(1..4));
        assert!(chat.grouping.is_inside_run(2) && chat.grouping.is_inside_run(3));
        // The run's header reads its running step, the steps and the live state.
        let Row::Tool(lead) = &chat.rows[3] else {
            panic!("expected the second call");
        };
        assert_eq!(lead.state(), ToolCallState::Running);
        // Opening the run opens it on its first part's row; a step opens on its own.
        chat.toggle_run(1);
        chat.toggle_step(3);
        let (Row::Tool(head), Row::Tool(step)) = (&chat.rows[1], &chat.rows[3]) else {
            panic!("expected calls");
        };
        assert!(head.run_open && step.expanded);
        // A reply ends the run; the next call starts a card of its own.
        chat.append_text("Found it.".into());
        call(&mut chat, "t3", true);
        assert_eq!(chat.grouping.run(1), Some(1..4));
        assert_eq!(chat.grouping.run(5), None);
    }

    #[test]
    fn stopping_marks_running_calls_and_the_thread_keeps_it() {
        let mut chat = Transcript::new();
        chat.push_user("Scan the channels.".into(), &[]);
        call(&mut chat, "t1", true);
        call(&mut chat, "t2", false);
        chat.stop_turn();
        let Row::Tool(stopped) = &chat.rows[2] else {
            panic!("expected the stopped call");
        };
        assert_eq!(stopped.state(), ToolCallState::Stopped);
        assert!(stopped.duration.is_some(), "it keeps how long it ran");
        assert!(stopped.presentation.output.is_none());
        let Row::Notice { text, level, .. } = &chat.rows[3] else {
            panic!("expected the Stopped notice");
        };
        assert_eq!(
            (text.as_ref(), *level),
            (chat_view::STOPPED_NOTICE, NoticeLevel::Stopped)
        );
        assert_eq!(chat.running_tools(), 0);
        // A turn's error and a gateway warning stay in the thread too.
        chat.push_notice("The provider refused the request.".into(), NoticeLevel::Error);
        assert!(matches!(
            chat.rows.last(),
            Some(Row::Notice {
                level: NoticeLevel::Error,
                ..
            })
        ));
        chat.push_notice("   ".into(), NoticeLevel::Warning);
        assert_eq!(chat.rows.len(), 5, "a blank notice is not kept");
    }

    #[test]
    fn the_new_messages_pill_clears_when_the_reader_comes_back() {
        let mut chat = Transcript::new();
        chat.follow = TimelineFollowState {
            following: false,
            unseen_rows: true,
        };
        assert!(chat.unseen_rows());
        chat.peer_prompt("phone", "another question".into());
        assert!(chat.unseen_rows(), "a peer prompt leaves the pill in place");
        chat.jump_to_latest();
        assert!(!chat.unseen_rows());
        chat.follow.unseen_rows = true;
        chat.push_user("hi".into(), &[]);
        assert!(!chat.unseen_rows(), "the owner's own message takes them to the end");
        chat.follow.unseen_rows = true;
        chat.reader_at_end();
        assert!(!chat.unseen_rows());
    }

    /// The open chat's own prompt out of view dots the scroll arrow; once
    /// it settles nothing does. (A card drawn on screen is `in_view`; core vectors cover that.)
    #[test]
    fn an_own_prompt_out_of_view_dots_the_scroll_arrow() {
        use hermes_core::design::prompt_arrow_dot;
        let mut chat = Transcript::new();
        assert!(!prompt_arrow_dot(chat.pending_prompt_items(&chat.open_prompts())));
        assert!(chat.add_approval(ApprovalPrompt {
            prompt_id: "ap-1".into(),
            execution_generation: Some(1),
            command: "ls".into(),
            description: String::new(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        }));
        // Not drawn on the last frame: out of view.
        assert!(prompt_arrow_dot(chat.pending_prompt_items(&chat.open_prompts())));
        assert_eq!(chat.open_prompt_row("ap-1"), Some(0));
        assert_eq!(
            chat.open_chat_prompts(),
            [("ap-1".to_owned(), PendingPromptKind::Approval, Some(1))]
        );
        chat.settle_prompt("ap-1");
        assert!(!prompt_arrow_dot(chat.pending_prompt_items(&chat.open_prompts())));
        assert_eq!(chat.open_prompt_row("ap-1"), None);
    }

    #[test]
    fn waiting_prompts_feed_the_prompt_toast_in_thread_order() {
        use hermes_core::design::{
            prompt_toast, prompt_toast_count_words, prompt_toast_minimised_after,
            prompt_toast_pill_words,
        };

        let mut chat = Transcript::new();
        let mut toast_state = crate::window::toast::PromptToastState::default();
        assert_eq!(prompt_toast(vec![], false), None);
        // The toast lists this chat's prompts only while another chat is open.
        let board = hermes_core::PromptNoticeBoard::default();
        let notices = |chat: &Transcript, open: &str| {
            board.update(crate::window::toast::chat_prompts("this", "This", chat), vec![open.into()])
        };
        let identities = |chat: &Transcript| -> Vec<String> {
            notices(chat, "other").into_iter().map(|n| n.identity).collect()
        };

        assert!(chat.add_approval(ApprovalPrompt {
            prompt_id: "ap-1".into(),
            execution_generation: Some(1),
            command: "wifi reload".into(),
            description: String::new(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        }));
        toast_state.sync_prompts(&identities(&chat));
        let prompts = chat.open_prompts();
        assert_eq!(prompts, [(0, PendingPromptKind::Approval)]);
        let t1 = prompt_toast(
            prompts.iter().map(|&(_, k)| k).collect(),
            toast_state.is_minimised(),
        )
        .expect("single approval");
        assert_eq!((t1.kind, t1.target, t1.count, t1.minimised), (PendingPromptKind::Approval, 0, 1, false));
        assert_eq!(prompt_toast_count_words(t1), None);
        assert_eq!(prompt_toast_pill_words(t1), "Approval needed");

        // Minimise with 1 prompt, then a new approval generation with the SAME id replaces it at
        // unchanged count = 1: identity changes, so the toast expands again.
        toast_state.minimise();
        assert!(toast_state.is_minimised());
        // Open, the chat's prompt is its card's, not the toast's.
        assert!(notices(&chat, "this").is_empty());
        let first_id = identities(&chat).pop().expect("gen 1 identity");
        assert!(chat.add_approval(ApprovalPrompt {
            prompt_id: "ap-1".into(),
            execution_generation: Some(2),
            command: "wifi reload --force".into(),
            description: String::new(),
            choices: vec!["once".into(), "deny".into()],
            replayed: false,
        }));
        let second = identities(&chat);
        assert_eq!(second.len(), 1, "one notice for the replaced approval");
        assert_ne!(first_id, second[0]);
        toast_state.sync_prompts(&identities(&chat));
        assert!(!toast_state.is_minimised(), "new approval generation must re-expand");

        // Minimise, then a sudo prompt arrives (count 1 -> 2): core rule expands.
        toast_state.minimise();
        assert!(chat.add_secure(secure::Prompt::Sudo(hermes_core::models::SudoPrompt {
            request_id: "sudo-1".into(),
            command: "sudo iw reg set PT".into(),
            replayed: false,
        })));
        toast_state.sync_prompts(&identities(&chat));
        assert!(!toast_state.is_minimised());

        let prompts = chat.open_prompts();
        assert_eq!(
            prompts,
            [(0, PendingPromptKind::Approval), (1, PendingPromptKind::Sudo)]
        );
        let t2 = prompt_toast(prompts.iter().map(|&(_, k)| k).collect(), false).expect("two");
        assert_eq!((t2.kind, t2.target, t2.count), (PendingPromptKind::Approval, 0, 2));
        assert_eq!(prompt_toast_count_words(t2), Some("1 of 2".into()));
        assert_eq!(prompt_toast_pill_words(t2), "2 waiting for you");

        // Minimise with 2, then answer one (2 -> 1): stays minimised and switches to Sudo.
        toast_state.minimise();
        chat.settle_prompt("ap-1");
        toast_state.sync_prompts(&identities(&chat));
        assert!(toast_state.is_minimised());
        let prompts = chat.open_prompts();
        assert_eq!(prompts, [(1, PendingPromptKind::Sudo)]);
        let t_sudo = prompt_toast(
            prompts.iter().map(|&(_, k)| k).collect(),
            toast_state.is_minimised(),
        )
        .expect("minimised sudo");
        assert_eq!((t_sudo.kind, t_sudo.count, t_sudo.minimised), (PendingPromptKind::Sudo, 1, true));
        assert_eq!(prompt_toast_pill_words(t_sudo), "Password requested");

        use PendingPromptKind::{Approval, Clarify, Secret, Sudo};
        let three = prompt_toast(vec![Clarify, Approval, Sudo], false).unwrap();
        assert_eq!((three.kind, three.target, three.count, three.minimised), (Clarify, 0, 3, false));
        assert_eq!(prompt_toast_count_words(three), Some("1 of 3".into()));
        assert_eq!(prompt_toast_pill_words(three), "3 waiting for you");

        let two = prompt_toast(vec![Secret, Clarify], true).unwrap();
        assert_eq!((two.kind, two.target, two.count, two.minimised), (Secret, 0, 2, true));
        assert_eq!(prompt_toast_count_words(two), Some("1 of 2".into()));
        assert_eq!(prompt_toast_pill_words(two), "2 waiting for you");

        // Exercise the core's shared minimisation vectors directly.
        assert!(!prompt_toast_minimised_after(1, 2, true));
        assert!(prompt_toast_minimised_after(2, 1, true));
        assert!(prompt_toast_minimised_after(2, 2, true));
        assert!(!prompt_toast_minimised_after(0, 1, true));
        assert!(!prompt_toast_minimised_after(3, 3, false));
    }

    #[test]
    fn an_approval_rings_its_pressed_answer_and_settles_quietly() {
        let mut chat = Transcript::new();
        assert!(chat.add_approval(ApprovalPrompt {
            prompt_id: "ap-1".into(),
            execution_generation: Some(1),
            command: "a\nb\nc\nd\ne".into(),
            description: String::new(),
            choices: vec!["once".into(), "session".into(), "deny".into()],
            replayed: false,
        }));
        chat.press_approval(0, Choice::Session);
        chat.toggle_full_request(0);
        let Row::Approval(card) = &chat.rows[0] else {
            panic!("expected the approval");
        };
        assert_eq!(card.pressed, Some(Choice::Session));
        assert!(card.full);
        chat.answer_approval(0, &chat.approval_target(0).unwrap(), Choice::Session, Err(hermes_core::HermesError::Connection { message: "closed".into() }));
        let Row::Approval(card) = &chat.rows[0] else {
            panic!("expected the approval");
        };
        assert!(card.is_open() && card.pressed.is_none());
        chat.settle_prompt("ap-1");
        let Row::Approval(card) = &chat.rows[0] else {
            panic!("expected the approval");
        };
        assert!(!card.is_open());
    }

    #[test]
    fn a_calls_details_are_labelled_blocks() {
        assert_eq!(
            changes_label("--- a/etc/config/wireless\n+++ b/etc/config/wireless\n@@ x"),
            "Changes · etc/config/wireless"
        );
        assert_eq!(changes_label("@@ -1 +1 @@\n-a\n+b"), "Changes");
        let mut chat = Transcript::new();
        call(&mut chat, "t1", true);
        let Row::Tool(tool) = &chat.rows[0] else {
            panic!("expected a call");
        };
        tool.ensure_details_cached();
        let labels: Vec<String> = tool
            .details_cache
            .borrow()
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|detail| detail.label.to_string())
            .collect();
        assert_eq!(labels, ["Command", "Output"]);
        let shown = tool.details_cache.borrow().as_ref().unwrap()[0].shown.to_string();
        assert_eq!(shown, "$ ls");
    }

    #[gpui::test]
    fn a_run_draws_its_steps_on_its_first_row_and_nothing_on_theirs(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut chat = Transcript::new();
        call(&mut chat, "t1", true);
        chat.append_reasoning("delta", "Then the survey.".into());
        call(&mut chat, "t2", true);
        chat.finish_turn(None);
        chat.toggle_run(0);
        chat.toggle_step(2);
        let draw = |chat: &Transcript, index: usize, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                crate::select::record_rendered_blocks(|| {
                    chat.render_row(
                        index,
                        false,
                        false,
                        false,
                        MediaContext {
                            gateway: "gw-1",
                            cwd: None,
                        },
                        None,
                        cx,
                        |_, _, _| {},
                    )
                })
                .1
            })
        };
        // The open run draws the thought between the calls and the open step's details, each
        // under its own row's keys.
        let blocks = draw(&chat, 0, cx);
        let texts: Vec<&str> = blocks.iter().map(|(_, text)| text.as_str()).collect();
        assert!(texts.contains(&"$ ls") && texts.contains(&"ok"), "{texts:?}");
        assert!(blocks.iter().any(|((row, _), _)| *row == 2));
        // Its steps' own rows draw nothing.
        assert!(draw(&chat, 1, cx).is_empty());
        assert!(draw(&chat, 2, cx).is_empty());
    }

    /// Two-up landscape rows and single images in a narrow column must not leave blank vertical
    /// space beneath their captions, and landscape pairs must stay landscape (never 4:5).
    #[gpui::test]
    fn media_cards_fit_frame_and_caption_without_blank_space(cx: &mut gpui::TestAppContext) {
        struct CardsView {
            width: f32,
            files: Vec<TranscriptFile>,
        }
        impl gpui::Render for CardsView {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                div()
                    .w(px(self.width))
                    .flex()
                    .flex_col()
                    .children(file_cards(
                        &self.files,
                        false,
                        MediaContext {
                            gateway: "gw-1",
                            cwd: None,
                        },
                        cx,
                        |_, _, _| {},
                    ))
            }
        }

        let make_file = |path: &str, name: &str| {
            TranscriptFile::remote(hermes_core::MessageFile {
                path: path.into(),
                name: name.into(),
                kind: hermes_core::MessageFileKind::Image,
            })
        };
        let ready = |path: &str, width: f32, height: f32| {
            crate::media::Media::Ready(crate::media::Preview {
                file: std::path::PathBuf::from(path),
                picture: std::path::PathBuf::from(path),
                width,
                height,
                pages: None,
                bytes: 72_000,
            })
        };

        cx.update(|cx| {
            crate::media::set(
                cx,
                MediaKey::Gateway {
                    gateway: "gw-1".into(),
                    path: "/srv/r1-chip-states.png".into(),
                },
                ready("/srv/r1-chip-states.png", 1335., 835.),
            );
            crate::media::set(
                cx,
                MediaKey::Gateway {
                    gateway: "gw-1".into(),
                    path: "/srv/r2-list.png".into(),
                },
                ready("/srv/r2-list.png", 1335., 610.),
            );
        });

        // 1. Two-up row of two landscape screenshots at standard desktop width.
        let pair_files = vec![
            make_file("/srv/r1-chip-states.png", "r1-chip-states.png"),
            make_file("/srv/r2-list.png", "r2-list.png"),
        ];
        let (_pair_view, pair_window) = cx.add_window_view(move |_window, _cx| CardsView {
            width: 600.,
            files: pair_files,
        });
        pair_window.run_until_parked();
        for (index, card_sel, frame_sel, caption_sel) in [
            (
                0usize,
                "message-media-card-0",
                "message-media-frame-0",
                "message-media-caption-0",
            ),
            (
                1usize,
                "message-media-card-1",
                "message-media-frame-1",
                "message-media-caption-1",
            ),
        ] {
            let card = pair_window
                .debug_bounds(card_sel)
                .expect("card laid out");
            let frame = pair_window
                .debug_bounds(frame_sel)
                .expect("frame laid out");
            let caption = pair_window
                .debug_bounds(caption_sel)
                .expect("caption laid out");
            assert!(
                frame.size.width > frame.size.height,
                "landscape pair tile {index} must stay landscape, not 4:5: {frame:?}"
            );
            assert!(
                card.size.height <= frame.size.height + caption.size.height + px(4. + 2.),
                "pair tile {index} must not leave blank space under caption: card={card:?} frame={frame:?} caption={caption:?}"
            );
        }

        // 2. Single landscape image inside a narrow 260 pt column (< 440 pt).
        let single_files = vec![make_file("/srv/r1-chip-states.png", "r1-chip-states.png")];
        let (_single_view, single_window) = cx.add_window_view(move |_window, _cx| CardsView {
            width: 260.,
            files: single_files,
        });
        single_window.run_until_parked();
        let card = single_window
            .debug_bounds("message-media-card-0")
            .expect("narrow single card laid out");
        let frame = single_window
            .debug_bounds("message-media-frame-0")
            .expect("narrow single frame laid out");
        let caption = single_window
            .debug_bounds("message-media-caption-0")
            .expect("narrow single caption laid out");
        assert!(
            frame.size.height > px(0.)
                && frame.size.width > frame.size.height
                && frame.size.width <= px(260.),
            "narrow single frame stays landscape inside its 260 pt column: {frame:?}"
        );
        assert!(
            card.size.height <= frame.size.height + caption.size.height + px(4. + 2.),
            "narrow single image must not leave blank space under caption: card={card:?} frame={frame:?} caption={caption:?}"
        );
    }
}
