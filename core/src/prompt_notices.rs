//! The prompt notices: the top toast only warns that a prompt waits in ANOTHER chat.
//! The open chat's own prompts are answered in its cards and never reach the toast.
//!
//! The apps already hold every live chat's open prompts (the source of the sidebar's needs-you
//! marks); they hand all of them to a `PromptNoticeBoard` with the chats on screen, and render what
//! it returns. The board owns the rules: which prompts become notices, their order (newest arrival
//! first), one notice per prompt across replays, reconnects and newer approval generations, and each
//! notice's tone and words.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::design::chat::{
    prompt_notice_title, prompt_notice_tone, PendingPromptKind, PromptNoticeTone,
};

/// One open prompt in a chat the app holds, visible or not.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct OpenChatPrompt {
    /// The app's stable key for the chat (gateway, profile and session); `visible_chats` uses it.
    pub chat_id: String,
    /// The chat's title as the sidebar shows it.
    pub chat_title: String,
    pub prompt_id: String,
    pub kind: PendingPromptKind,
    /// An approval's execution generation (§4); `None` for the rest.
    pub execution_generation: Option<i64>,
}

/// A prompt waiting in a chat that is not on screen: the toast shows it; a tap opens `chat_id` at
/// `prompt_id`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct PromptNotice {
    pub chat_id: String,
    pub chat_title: String,
    pub prompt_id: String,
    pub kind: PendingPromptKind,
    pub execution_generation: Option<i64>,
    pub tone: PromptNoticeTone,
    /// "Approval needed · Deploy chat".
    pub title: String,
    /// Changes when this is a different prompt or a newer generation of it: the toast expands and
    /// announces again only when it changes.
    pub identity: String,
}

#[derive(Default)]
struct BoardState {
    next: u64,
    /// (chat, prompt) → (generation shown, arrival order).
    seen: HashMap<(String, String), (Option<i64>, u64)>,
}

/// Remembers when each open prompt arrived so notices stay newest first and a replayed prompt keeps
/// its place. One per app (window on macOS); feed it on every change of any chat's prompts or of
/// what is on screen.
#[derive(Default, uniffi::Object)]
pub struct PromptNoticeBoard {
    state: Mutex<BoardState>,
}

#[uniffi::export]
impl PromptNoticeBoard {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The notices for every open prompt (`prompts`, all chats, in any order) outside the chats on
    /// screen (`visible_chats`: the open chat, and on macOS the split pane's too), newest first.
    ///
    /// - A prompt listed twice (an approval replaced by a newer generation) is one notice, the
    ///   newest generation's; a newer generation counts as a new arrival.
    /// - A prompt seen before at the same generation (a replay, a reconnect) keeps its place.
    /// - A prompt no longer listed (settled, answered elsewhere, stale) is forgotten.
    pub fn update(&self, prompts: Vec<OpenChatPrompt>, visible_chats: Vec<String>) -> Vec<PromptNotice> {
        let mut newest: Vec<OpenChatPrompt> = Vec::with_capacity(prompts.len());
        for prompt in prompts {
            match newest
                .iter_mut()
                .find(|kept| kept.chat_id == prompt.chat_id && kept.prompt_id == prompt.prompt_id)
            {
                Some(kept) if prompt.execution_generation > kept.execution_generation => *kept = prompt,
                Some(_) => {}
                None => newest.push(prompt),
            }
        }
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = &mut *state;
        state
            .seen
            .retain(|(chat, id), _| newest.iter().any(|p| &p.chat_id == chat && &p.prompt_id == id));
        let mut ordered: Vec<(u64, OpenChatPrompt)> = newest
            .into_iter()
            .map(|prompt| {
                let key = (prompt.chat_id.clone(), prompt.prompt_id.clone());
                let order = match state.seen.get(&key) {
                    Some(&(generation, order)) if generation == prompt.execution_generation => order,
                    _ => {
                        state.next += 1;
                        state.seen.insert(key, (prompt.execution_generation, state.next));
                        state.next
                    }
                };
                (order, prompt)
            })
            .filter(|(_, prompt)| !visible_chats.contains(&prompt.chat_id))
            .collect();
        ordered.sort_by(|a, b| b.0.cmp(&a.0));
        ordered
            .into_iter()
            .map(|(_, prompt)| PromptNotice {
                tone: prompt_notice_tone(prompt.kind),
                title: prompt_notice_title(prompt.kind, prompt.chat_title.clone()),
                identity: format!(
                    "{}\u{1f}{}\u{1f}{}",
                    prompt.chat_id,
                    prompt.prompt_id,
                    prompt.execution_generation.map_or_else(|| "-".into(), |g| g.to_string())
                ),
                chat_id: prompt.chat_id,
                chat_title: prompt.chat_title,
                prompt_id: prompt.prompt_id,
                kind: prompt.kind,
                execution_generation: prompt.execution_generation,
            })
            .collect()
    }
}
