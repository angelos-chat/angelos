//! What an open chat offers and folds (rules R5–R9, R11, R12): the reasoning's latest line, when
//! the thread follows new rows, the to-do count, a message's actions, an approval's buttons, the
//! pending-prompt bar, a clarify's quick pick and a notice's level. Pure; the apps word and draw
//! the result.

use crate::models::{ClarifyQuestion, TodoItem};

// MARK: - R5 Folding and following

/// Characters of reasoning read from its end for the latest line: the line is one ellipsised row,
/// and each streamed chunk costs the same however long the reasoning grows.
const REASONING_TAIL_CHARS: usize = 400;

/// Lines an approval's command shows before it folds behind "Show full request".
const APPROVAL_COMMAND_FOLDED_LINES: u32 = 4;

/// The last line with text in `text`, trimmed, read from its last 400 characters only: what a
/// folded Thinking row shows while reasoning streams. An app may pass only the text's tail.
#[uniffi::export]
pub fn latest_reasoning_line(text: String) -> String {
    let start = text
        .char_indices()
        .rev()
        .nth(REASONING_TAIL_CHARS - 1)
        .map_or(0, |(index, _)| index);
    text[start..]
        .split(['\n', '\r'])
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// Lines (as drawn, wrapping included) an approval's command shows folded; a command the app
/// cuts there offers "Show full request".
#[uniffi::export]
pub fn approval_command_folded_lines() -> u32 {
    APPROVAL_COMMAND_FOLDED_LINES
}

/// Whether the thread follows its end, and whether rows arrived while it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TimelineFollowState {
    /// New rows and text pull the thread down to its end.
    #[uniffi(default = true)]
    pub following: bool,
    /// Rows arrived while the reader was away from the end: the scroll button reads
    /// "New messages".
    #[uniffi(default = false)]
    pub unseen_rows: bool,
}

impl Default for TimelineFollowState {
    fn default() -> Self {
        Self {
            following: true,
            unseen_rows: false,
        }
    }
}

/// What happened to the thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TimelineFollowEvent {
    /// The reader scrolled (a drag, a fling, the system's scroll actions; never the thread's own
    /// follow scrolls). `toward_earlier`: it moved the thread back; `at_end`: the end is in view.
    ReaderScrolled { toward_earlier: bool, at_end: bool },
    /// The owner's own message was added.
    OwnMessageAdded,
    /// The reader tapped the scroll button or the "New messages" pill.
    JumpedToLatest,
    /// Rows were added (streamed text growing in a row is not a new row).
    RowsAdded,
}

/// The follow state after `event` (Android's `TimelineFollow`): scrolling back by any amount lets
/// go; only scrolling back to the end, the button or the owner's own message takes it up again.
/// New rows never move a reader who scrolled up: they mark the rows unseen.
#[uniffi::export]
pub fn timeline_follow(
    state: TimelineFollowState,
    event: TimelineFollowEvent,
) -> TimelineFollowState {
    let latest = TimelineFollowState {
        following: true,
        unseen_rows: false,
    };
    match event {
        TimelineFollowEvent::ReaderScrolled {
            toward_earlier: true,
            ..
        } => TimelineFollowState {
            following: false,
            ..state
        },
        TimelineFollowEvent::ReaderScrolled { at_end: true, .. } => latest,
        TimelineFollowEvent::ReaderScrolled { .. } => state,
        TimelineFollowEvent::OwnMessageAdded | TimelineFollowEvent::JumpedToLatest => latest,
        TimelineFollowEvent::RowsAdded => TimelineFollowState {
            unseen_rows: state.unseen_rows || !state.following,
            ..state
        },
    }
}

// MARK: - R6 To-dos

/// A to-do row's state (the gateway's `status`); a status this core does not know is pending.
/// Completed and cancelled rows are closed: struck through and quiet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TodoItemState {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

#[uniffi::export]
pub fn todo_item_state(status: String) -> TodoItemState {
    match status.as_str() {
        "in_progress" => TodoItemState::InProgress,
        "completed" => TodoItemState::Completed,
        "cancelled" => TodoItemState::Cancelled,
        _ => TodoItemState::Pending,
    }
}

/// The to-do card's header: "To-dos `done`/`total`" and, folded, the current item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TodoListProgress {
    /// Completed items (cancelled ones are closed but not done).
    pub done: u32,
    pub total: u32,
    /// Index of the first item in progress.
    pub current: Option<u32>,
}

#[uniffi::export]
pub fn todo_progress(todos: Vec<TodoItem>) -> TodoListProgress {
    let state = |todo: &TodoItem| todo_item_state(todo.status.clone());
    TodoListProgress {
        done: todos
            .iter()
            .filter(|todo| state(todo) == TodoItemState::Completed)
            .count() as u32,
        total: todos.len() as u32,
        current: todos
            .iter()
            .position(|todo| state(todo) == TodoItemState::InProgress)
            .map(|index| index as u32),
    }
}

// MARK: - R7 Message actions

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ChatMessageRole {
    User,
    Assistant,
}

/// What the app knows about a message when its actions may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct MessageActionsInput {
    pub role: ChatMessageRole,
    /// It has text to copy.
    pub has_text: bool,
    /// The gateway stored it (it has a row id; a streamed message gets one when the chat reloads).
    pub stored: bool,
    /// It is the chat's newest assistant reply.
    pub newest_reply: bool,
    /// No turn is running or on its way, no edit of the session is in flight, and the live history
    /// is loaded (not a cached copy).
    pub idle: bool,
    pub connected: bool,
}

/// An action a message offers, in the order the apps show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ChatMessageAction {
    Copy,
    /// "Rewind to here…": removes this message and everything after it.
    Rewind,
    /// Send `/retry` (the newest reply only).
    Retry,
    /// "Branch from here": a new chat with the history through this message.
    Branch,
}

/// The actions `message` offers (Copy · Rewind · Retry · Branch, those that apply): Copy when it has
/// text; Rewind for the owner's stored message, Branch for any stored message, while the chat is
/// idle and connected; Retry under the newest reply while the chat is idle and connected (it sends
/// `/retry`).
#[uniffi::export]
pub fn message_actions(message: MessageActionsInput) -> Vec<ChatMessageAction> {
    let history = message.idle && message.connected;
    let user = message.role == ChatMessageRole::User;
    [
        (ChatMessageAction::Copy, message.has_text),
        (ChatMessageAction::Rewind, history && message.stored && user),
        (
            ChatMessageAction::Retry,
            history && message.newest_reply && !user,
        ),
        (ChatMessageAction::Branch, history && message.stored),
    ]
    .into_iter()
    .filter_map(|(action, offered)| offered.then_some(action))
    .collect()
}

// MARK: - R8 Approval buttons

/// An answer the gateway offers an approval with (`ApprovalChoice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ApprovalChoiceKind {
    /// `once`: "Allow once".
    Once,
    /// `session`: "Allow for session".
    Session,
    /// `always`: "Always allow".
    Always,
    /// `deny`: "Reject".
    Deny,
}

/// How the approval card lays its buttons out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ApprovalLayout {
    /// Desktop, one row: Reject at the leading edge, then Always allow · Allow for session ·
    /// Allow once at the trailing edge.
    Row,
    /// Phones, a 2 × 2 grid read row by row: Reject · Allow once / Allow for session · Always allow.
    Grid,
}

/// How a button looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ApprovalButtonRole {
    /// ACCENT fill: the usual answer.
    Primary,
    /// The quieter allows.
    Secondary,
    /// Reject: DANGER words, no fill.
    Destructive,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct ApprovalButton {
    /// The gateway's word, which `respond_approval` sends back.
    pub choice: String,
    pub kind: ApprovalChoiceKind,
    pub role: ApprovalButtonRole,
}

/// The buttons for the choices the gateway offers, in `layout`'s order. The primary is Allow once,
/// or the gateway's first allow when it does not offer once. Words outside the contract's
/// `ApprovalChoice` and repeats are left out.
#[uniffi::export]
pub fn approval_buttons(choices: Vec<String>, layout: ApprovalLayout) -> Vec<ApprovalButton> {
    use ApprovalChoiceKind::*;
    let kind = |word: &str| match word {
        "once" => Some(Once),
        "session" => Some(Session),
        "always" => Some(Always),
        "deny" => Some(Deny),
        _ => None,
    };
    let offered: Vec<ApprovalChoiceKind> = choices.iter().filter_map(|word| kind(word)).collect();
    let primary = if offered.contains(&Once) {
        Some(Once)
    } else {
        offered.iter().copied().find(|k| *k != Deny)
    };
    let order = match layout {
        ApprovalLayout::Row => [Deny, Always, Session, Once],
        ApprovalLayout::Grid => [Deny, Once, Session, Always],
    };
    order
        .into_iter()
        .filter(|k| offered.contains(k))
        .map(|k| ApprovalButton {
            choice: match k {
                Once => "once",
                Session => "session",
                Always => "always",
                Deny => "deny",
            }
            .into(),
            kind: k,
            role: if k == Deny {
                ApprovalButtonRole::Destructive
            } else if Some(k) == primary {
                ApprovalButtonRole::Primary
            } else {
                ApprovalButtonRole::Secondary
            },
        })
        .collect()
}

// MARK: - R9 The pending-prompt bar

/// A prompt the turn waits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum PendingPromptKind {
    /// "Approval needed".
    Approval,
    /// "Hermes asked a question".
    Clarify,
    /// "Password requested".
    Sudo,
    /// A credential.
    Secret,
}

/// An unanswered prompt, in the thread's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct PendingPromptItem {
    pub kind: PendingPromptKind,
    /// It is in front of the reader. An approval or a question: its card is on screen. A sudo or
    /// secret prompt: its secure entry (helper window, dialog, sheet) is open; hidden, the bar
    /// brings it back wherever its card is.
    pub in_view: bool,
}

/// The bar over the composer (README §2 Approval, "Out of view"): its glyph and words come from
/// `kind`; View brings back the prompt `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct PendingPromptBar {
    pub kind: PendingPromptKind,
    /// Index into the prompts: an approval or a question scrolls its card to the centre; a sudo or
    /// secret prompt opens its secure entry again.
    pub target: u32,
    /// Unanswered prompts in all; above 1 the app says how many wait.
    pub count: u32,
}

/// The bar for the chat's unanswered `prompts` (in the thread's order), or none: a hidden sudo or
/// secret prompt first (the turn cannot go on without it), else the first prompt when it is out of
/// view. While the first prompt is in view there is no bar.
#[uniffi::export]
pub fn pending_prompt_bar(prompts: Vec<PendingPromptItem>) -> Option<PendingPromptBar> {
    let secure = |kind| matches!(kind, PendingPromptKind::Sudo | PendingPromptKind::Secret);
    let target = prompts
        .iter()
        .position(|prompt| secure(prompt.kind) && !prompt.in_view)
        .or_else(|| prompts.first().filter(|prompt| !prompt.in_view).map(|_| 0))?;
    Some(PendingPromptBar {
        kind: prompts[target].kind,
        target: target as u32,
        count: prompts.len() as u32,
    })
}

/// The top prompt toast replacing the pending-prompt bar: one floating overlay at the top of the
/// open chat column showing the oldest unanswered prompt (`target` 0) and how many wait (`count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct PromptToast {
    pub kind: PendingPromptKind,
    /// Index into the unanswered prompts (always 0: oldest first, in thread order).
    pub target: u32,
    /// Unanswered prompts in this chat.
    pub count: u32,
    /// Whether the toast is collapsed to its top pill.
    pub minimised: bool,
}

/// The title shown in the prompt toast's head row (and in its minimised pill when `count == 1`).
#[uniffi::export]
pub fn prompt_toast_title(kind: PendingPromptKind) -> String {
    match kind {
        PendingPromptKind::Approval => "Approval needed",
        PendingPromptKind::Clarify => "Hermes asked a question",
        PendingPromptKind::Sudo => "Password requested",
        PendingPromptKind::Secret => "Credential requested",
    }
    .into()
}

/// The prompt toast for the chat's unanswered `prompts` (in thread order, oldest first), or none
/// when nothing waits.
#[uniffi::export]
pub fn prompt_toast(prompts: Vec<PendingPromptKind>, minimised: bool) -> Option<PromptToast> {
    let kind = *prompts.first()?;
    Some(PromptToast {
        kind,
        target: 0,
        count: prompts.len() as u32,
        minimised,
    })
}

/// The "1 of N" count shown in the toast header when more than one prompt waits; `None` when one.
#[uniffi::export]
pub fn prompt_toast_count_words(toast: PromptToast) -> Option<String> {
    (toast.count > 1).then(|| format!("1 of {}", toast.count))
}

/// The words shown on the minimised pill: "N waiting for you" when more than one prompt waits, or
/// the prompt kind's title when one waits.
#[uniffi::export]
pub fn prompt_toast_pill_words(toast: PromptToast) -> String {
    if toast.count > 1 {
        format!("{} waiting for you", toast.count)
    } else {
        prompt_toast_title(toast.kind)
    }
}

/// Whether the prompt toast stays minimised after the waiting count changes from `previous_count`
/// to `count`: any newly arriving prompt (`count > previous_count`) expands the toast again.
#[uniffi::export]
pub fn prompt_toast_minimised_after(previous_count: u32, count: u32, minimised: bool) -> bool {
    minimised && count <= previous_count
}

// MARK: - R9b Prompt notices (the toast warns about prompts in OTHER chats)

/// The colour a prompt notice wears. The apps map it onto tokens they already have: `Warning` →
/// `WARNING`, `Danger` → `DANGER`, `Neutral` → the app's non-alarming chrome (ACCENT / MUTED).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum PromptNoticeTone {
    Warning,
    Danger,
    Neutral,
}

/// Each prompt kind's colour: an approval is
/// amber, a sudo or secret prompt red because it asks for a credential, a question neutral.
#[uniffi::export]
pub fn prompt_notice_tone(kind: PendingPromptKind) -> PromptNoticeTone {
    match kind {
        PendingPromptKind::Approval => PromptNoticeTone::Warning,
        PendingPromptKind::Sudo | PendingPromptKind::Secret => PromptNoticeTone::Danger,
        PendingPromptKind::Clarify => PromptNoticeTone::Neutral,
    }
}

/// A notice's words: what waits and where, "Approval needed · Deploy chat". A chat with no title
/// gives the kind's title alone.
#[uniffi::export]
pub fn prompt_notice_title(kind: PendingPromptKind, chat_title: String) -> String {
    let chat = chat_title.trim();
    if chat.is_empty() {
        prompt_toast_title(kind)
    } else {
        format!("{} · {chat}", prompt_toast_title(kind))
    }
}

/// The minimised notice pill's words: "N waiting for you" when more than one notice waits, else the
/// one notice's `title` (`prompt_notice_title`).
#[uniffi::export]
pub fn prompt_notice_pill_words(toast: PromptToast, title: String) -> String {
    if toast.count > 1 {
        prompt_toast_pill_words(toast)
    } else {
        title
    }
}

/// Whether the open chat's scroll-to-bottom arrow wears the amber dot:
/// one of the chat's own prompts (`prompts`, `in_view` = its card is
/// on screen) is scrolled out of view. The open chat's prompts never reach the toast.
#[uniffi::export]
pub fn prompt_arrow_dot(prompts: Vec<PendingPromptItem>) -> bool {
    prompts.iter().any(|prompt| !prompt.in_view)
}

// MARK: - R11 Clarify

/// Whether a tap on a choice answers the question at once (no Submit): one question, single
/// choice, with choices, and nothing saved yet (`any_locked`: a batch's answers already locked).
#[uniffi::export]
pub fn clarify_quick_pick(questions: Vec<ClarifyQuestion>, any_locked: bool) -> bool {
    !any_locked
        && matches!(questions.as_slice(), [question] if !question.multi_select && !question.choices.is_empty())
}

// MARK: - R12 Notices

/// How a notice in the thread looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum NoticeLevel {
    /// MUTED ⓘ.
    Info,
    /// A quiet expandable note below the assistant reply.
    ReviewSummary,
    /// WARNING △, MUTED text.
    Warning,
    /// DANGER octagon and text. A turn's error (`SessionEvent::Error`) is one too.
    Error,
    /// MUTED square, "Stopped": the app's own notice when the owner stops a turn; never a
    /// gateway level.
    Stopped,
}

/// A gateway notice's level (`SessionEvent::Notice`'s `level`, any case): `error` / `err`,
/// `warning` / `warn`, or `review.summary`. Anything else is info.
#[uniffi::export]
pub fn notice_level(level: String) -> NoticeLevel {
    match level.trim().to_ascii_lowercase().as_str() {
        "error" | "err" => NoticeLevel::Error,
        "warning" | "warn" => NoticeLevel::Warning,
        "review.summary" => NoticeLevel::ReviewSummary,
        _ => NoticeLevel::Info,
    }
}

/// A single decision for the first row of the turn. Prompts pause the working animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TurnPhase {
    Loading,
    Streaming,
    Waiting,
    Done,
}

#[uniffi::export]
pub fn turn_phase(running: bool, waiting: bool, has_content: bool) -> TurnPhase {
    match (running, waiting, has_content) {
        (_, true, _) => TurnPhase::Waiting,
        (false, _, _) => TurnPhase::Done,
        (true, _, false) => TurnPhase::Loading,
        (true, _, true) => TurnPhase::Streaming,
    }
}

/// Minimum width / height of a bounded chat preview (4:5 portrait cap for tall screenshots).
pub const MEDIA_PREVIEW_MIN_RATIO: f64 = 0.8;
/// Maximum width / height of a bounded chat preview (wide screenshots stay uncropped up to 2.4:1).
pub const MEDIA_PREVIEW_MAX_RATIO: f64 = 2.4;

/// Width / height of a bounded chat preview. Keep the full resolution for the viewer.
#[uniffi::export]
pub fn media_preview_ratio(width: f64, height: f64) -> f64 {
    if width.is_finite() && height.is_finite() && width > 0. && height > 0. {
        (width / height).clamp(MEDIA_PREVIEW_MIN_RATIO, MEDIA_PREVIEW_MAX_RATIO)
    } else {
        1.0
    }
}

/// Shared width / height for a two-up pair of chat previews so both tiles share one height
/// without forcing landscape screenshots into a portrait 4:5 crop.
#[uniffi::export]
pub fn media_pair_ratio(first_w: f64, first_h: f64, second_w: f64, second_h: f64) -> f64 {
    let a = media_preview_ratio(first_w, first_h);
    let b = media_preview_ratio(second_w, second_h);
    ((a + b) * 0.5).clamp(MEDIA_PREVIEW_MIN_RATIO, MEDIA_PREVIEW_MAX_RATIO)
}

/// Whether a non-PDF preview should fit whole (Contain) inside `slot_ratio` instead of cropping
/// its left/right edges (Cover): true for ultra-wide images above the 2.4:1 cap, and for a wide
/// image in a mixed pair where Cover would crop more than 20% of its width.
#[uniffi::export]
pub fn media_preview_uses_contain(width: f64, height: f64, slot_ratio: f64) -> bool {
    if !width.is_finite()
        || !height.is_finite()
        || !slot_ratio.is_finite()
        || width <= 0.
        || height <= 0.
        || slot_ratio <= 0.
    {
        return false;
    }
    let natural = width / height;
    natural > MEDIA_PREVIEW_MAX_RATIO || natural > slot_ratio * 1.25
}

#[test]
fn turn_phases_and_bounded_previews() {
    assert_eq!(turn_phase(true, false, false), TurnPhase::Loading);
    assert_eq!(turn_phase(true, false, true), TurnPhase::Streaming);
    assert_eq!(turn_phase(true, true, true), TurnPhase::Waiting);
    assert_eq!(turn_phase(false, false, true), TurnPhase::Done);
    assert_eq!(media_preview_ratio(824., 1830.), 0.8);
    assert_eq!(media_preview_ratio(1., 1.), 1.);
    assert_eq!(media_preview_ratio(4., 1.), 2.4);
}
