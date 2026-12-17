//! What a chat shows while its history is read from the gateway (§3o.B), the rule Android and
//! iOS keep too: the copy kept on this computer shows at once under a quiet line saying new
//! messages are loading; sending waits for the gateway's history; a failed read keeps the copy,
//! with the failure and Retry. With no copy the grey shapes stand in, as before.

use hermes_core::BotSession;

/// Over the kept copy while the gateway's history is on its way (the same words on every app).
pub const LOADING_NEW: &str = "Loading new messages… You can send once they’re in.";
/// Over the kept copy when the gateway's history could not be read; Retry beside it.
pub const LOAD_NEW_FAILED: &str = "Couldn’t load new messages.";

/// What the chat area shows of a chat's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryView {
    /// Nothing kept and the read under way: the grey shapes.
    Skeleton,
    /// The kept copy, with `LOADING_NEW`.
    LoadingNew,
    /// The kept copy, with `LOAD_NEW_FAILED`, the reason and Retry.
    LoadNewFailed(String),
    /// Nothing kept and the read failed.
    Failed(String),
    /// The gateway's history.
    Live,
}

impl HistoryView {
    pub fn of(has_rows: bool, loading: bool, error: Option<&str>) -> Self {
        match (loading, error) {
            (true, _) if has_rows => Self::LoadingNew,
            (true, _) => Self::Skeleton,
            (false, Some(error)) if has_rows => Self::LoadNewFailed(error.to_owned()),
            (false, Some(error)) => Self::Failed(error.to_owned()),
            (false, None) => Self::Live,
        }
    }

    /// Sending waits for the gateway's history.
    pub fn send_ready(&self) -> bool {
        *self == Self::Live
    }

    /// Why the read failed, when it did.
    pub fn failure(&self) -> Option<&str> {
        match self {
            Self::LoadNewFailed(error) | Self::Failed(error) => Some(error),
            _ => None,
        }
    }

    /// A failed read stays on screen only over a kept copy; with nothing kept the chat shown
    /// before comes back with the reason, as it did.
    pub fn stays_on_failure(&self) -> bool {
        matches!(self, Self::LoadNewFailed(_))
    }
}

/// The chat a bot's tap shows before the gateway answers: the tip its known chat last resolved
/// to, else that chat itself. `None` for a bot with no known chat (`BotTap::Placeholder`).
pub fn bot_preview_id(canonical: Option<&BotSession>) -> Option<&str> {
    let session = canonical?;
    session
        .resolved_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .or(Some(session.id.as_str()))
        .filter(|id| !id.is_empty())
}

/// How a held read is asked for again (Retry): the request it started with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reopen {
    /// A chat from a tab or a list: read it by its id.
    Chat { profile: String },
    /// A bot's chat: ask for the bot's chat again, which follows it if it moved.
    Bot { name: String, canonical: Option<String> },
}

impl Reopen {
    /// The profile the chat is read under; a bot's chat is its own profile's.
    pub fn profile(&self) -> &str {
        match self {
            Self::Chat { profile } => profile,
            Self::Bot { name, .. } => name,
        }
    }

    /// Whether a failed read stays on screen with the reason and Retry. A bot's tap switched to
    /// its chat, so its failure stays even with nothing kept (§3o.B round 2); any other chat
    /// stays only over a kept copy.
    pub fn keeps_failure(&self, view: &HistoryView) -> bool {
        view.stays_on_failure() || (matches!(self, Self::Bot { .. }) && view.failure().is_some())
    }
}

/// Whether a failed read stays on screen with the reason and Retry: as `Reopen::keeps_failure`
/// says, and also whenever something was typed or picked for the chat while it loaded (§3o.C),
/// so that it waits for Retry rather than going with the chat.
pub fn keeps_failed_open(reopen: &Reopen, view: &HistoryView, typed_or_picked: bool) -> bool {
    reopen.keeps_failure(view) || (typed_or_picked && view.failure().is_some())
}

/// What the composer asks of the gateway besides sending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeKind {
    /// The model, the reasoning effort, fast mode.
    Setting,
    /// The models the picker offers.
    ModelList,
    /// Steering, the queue, `@` paths: things done in the chat's history.
    Other,
}

/// What happens to it (§3o.C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeRoute {
    /// Asked of the gateway now.
    Send,
    /// Kept on this computer and shown at once; applied once the history is in (core
    /// `held_picks`).
    Hold,
    /// Not done: it waits for the history, as Send does.
    Wait,
}

/// `holds_picks` is the core's `composer_holds_picks` for the chat on screen: its history is not
/// in yet, or what was picked meanwhile is still being applied.
pub fn compose_route(kind: ComposeKind, holds_picks: bool) -> ComposeRoute {
    match (kind, holds_picks) {
        (_, false) | (ComposeKind::ModelList, true) => ComposeRoute::Send,
        (ComposeKind::Setting, true) => ComposeRoute::Hold,
        (ComposeKind::Other, true) => ComposeRoute::Wait,
    }
}

/// The words a chat opens with when the composer was lent to it while it loaded (§3o.C): what
/// was typed then, else the words it was set aside with.
pub fn lent_words(typed: String, kept: String) -> String {
    if typed.is_empty() { kept } else { typed }
}

/// The bot's known chat as this window holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// Not in a tab.
    No,
    /// In a tab, live, under the bot.
    Fresh,
    /// In a tab, out of date, under the bot.
    Stale,
    /// In a tab under another profile.
    OtherProfile,
}

/// What a bot's tap puts on screen in the same frame, before the gateway answers (§3o.B round 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotTap {
    /// Its chat is already loaded here: shown as it is, under the loading line.
    Loaded(String),
    /// Its known chat, from the copy kept on this computer, else the grey shapes.
    Known(String),
    /// Nothing to show yet: the grey shapes under the bot's name until the gateway names the
    /// chat. Also for a chat held under another profile: its rows are not the bot's to show.
    Placeholder,
}

/// `known` is `bot_preview_id`, `None` too when it is on another gateway than the window lists.
pub fn bot_tap(known: Option<&str>, held: Held) -> BotTap {
    match (known, held) {
        (None, _) | (Some(_), Held::OtherProfile) => BotTap::Placeholder,
        (Some(id), Held::Fresh) => BotTap::Loaded(id.to_owned()),
        (Some(id), Held::No | Held::Stale) => BotTap::Known(id.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, resolved: Option<&str>) -> BotSession {
        BotSession {
            id: id.into(),
            resolved_id: resolved.map(str::to_owned),
            title: None,
            root_title: None,
            preview: None,
            last_active: None,
            message_count: None,
            live_message_count: None,
        }
    }

    #[test]
    fn the_rule_is_the_same_on_every_app() {
        assert_eq!(HistoryView::of(false, true, None), HistoryView::Skeleton);
        assert_eq!(HistoryView::of(true, true, None), HistoryView::LoadingNew);
        assert_eq!(
            HistoryView::of(true, false, Some("refused")),
            HistoryView::LoadNewFailed("refused".into())
        );
        assert_eq!(HistoryView::of(false, false, Some("refused")), HistoryView::Failed("refused".into()));
        assert_eq!(HistoryView::of(true, false, None), HistoryView::Live);
        assert_eq!(HistoryView::of(false, false, None), HistoryView::Live);
        assert_eq!(LOADING_NEW, "Loading new messages… You can send once they’re in.");
        assert_eq!(LOAD_NEW_FAILED, "Couldn’t load new messages.");
    }

    #[test]
    fn sending_waits_for_the_live_history() {
        for view in [
            HistoryView::Skeleton,
            HistoryView::LoadingNew,
            HistoryView::LoadNewFailed("x".into()),
            HistoryView::Failed("x".into()),
        ] {
            assert!(!view.send_ready(), "{view:?}");
        }
        assert!(HistoryView::Live.send_ready());
    }

    #[test]
    fn only_a_kept_copy_stays_on_screen_when_the_read_fails() {
        let kept = HistoryView::of(true, false, Some("refused"));
        assert!(kept.stays_on_failure());
        assert_eq!(kept.failure(), Some("refused"));
        let bare = HistoryView::of(false, false, Some("refused"));
        assert!(!bare.stays_on_failure());
        assert_eq!(bare.failure(), Some("refused"));
        assert_eq!(HistoryView::LoadingNew.failure(), None);
        assert!(!HistoryView::Live.stays_on_failure());
    }

    #[test]
    fn a_failed_bot_open_stays_on_screen_even_with_nothing_kept() {
        let bot = Reopen::Bot { name: "atlas".into(), canonical: None };
        let chat = Reopen::Chat { profile: "default".into() };
        let bare = HistoryView::of(false, false, Some("refused"));
        let kept = HistoryView::of(true, false, Some("refused"));
        assert!(bot.keeps_failure(&bare));
        assert!(bot.keeps_failure(&kept));
        assert!(!chat.keeps_failure(&bare), "a chat with nothing kept goes back, as before");
        assert!(chat.keeps_failure(&kept));
        assert!(!bot.keeps_failure(&HistoryView::Live));
        assert!(!bot.keeps_failure(&HistoryView::Skeleton));
    }

    #[test]
    fn a_bot_tap_always_shows_something_at_once() {
        assert_eq!(bot_tap(Some("tip"), Held::Fresh), BotTap::Loaded("tip".into()));
        assert_eq!(bot_tap(Some("tip"), Held::No), BotTap::Known("tip".into()));
        assert_eq!(bot_tap(Some("tip"), Held::Stale), BotTap::Known("tip".into()));
        // The profile guard: another profile's rows are not shown as the bot's.
        assert_eq!(bot_tap(Some("tip"), Held::OtherProfile), BotTap::Placeholder);
        for held in [Held::No, Held::Fresh, Held::Stale, Held::OtherProfile] {
            assert_eq!(bot_tap(None, held), BotTap::Placeholder);
        }
    }

    /// The owner (2026-12-16): no open says it is loading only in the status line; every open
    /// switches to the chat (§3o.B round 2). The words must not come back outside tests.
    #[test]
    fn no_open_path_sets_the_old_status_line() {
        let needle = ["Opening", " chat"].concat();
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let src = [manifest.join("src/window.rs"), manifest.join("../src/window.rs")]
            .into_iter()
            .find(|path| path.exists())
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
            .expect("the desktop sources");
        let mut stack = vec![src];
        let mut seen = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    seen += 1;
                    let text = std::fs::read_to_string(&path).unwrap();
                    // Only the code before a file's tests counts.
                    let code = text.split("#[cfg(test)]\nmod tests").next().unwrap_or_default();
                    assert!(!code.contains(&needle), "{} still says it", path.display());
                }
            }
        }
        assert!(seen > 20, "read the desktop sources ({seen} files)");
    }

    #[test]
    fn a_chat_is_read_under_its_profile_and_a_bots_under_its_own() {
        assert_eq!(Reopen::Chat { profile: "work".into() }.profile(), "work");
        assert_eq!(Reopen::Bot { name: "atlas".into(), canonical: None }.profile(), "atlas");
    }

    /// §3o.C: while the history is on its way (or what was picked meanwhile is applied) a pick is
    /// held and shown, the model list is still read, and the rest waits as Send does.
    #[test]
    fn during_a_load_picks_are_held_and_the_rest_waits() {
        assert_eq!(compose_route(ComposeKind::Setting, true), ComposeRoute::Hold);
        assert_eq!(compose_route(ComposeKind::ModelList, true), ComposeRoute::Send);
        assert_eq!(compose_route(ComposeKind::Other, true), ComposeRoute::Wait);
        for kind in [ComposeKind::Setting, ComposeKind::ModelList, ComposeKind::Other] {
            assert_eq!(compose_route(kind, false), ComposeRoute::Send, "{kind:?} on a live chat");
        }
    }

    #[test]
    fn the_words_typed_while_a_chat_loads_go_with_it() {
        assert_eq!(lent_words("typed".into(), "kept".into()), "typed");
        assert_eq!(lent_words(String::new(), "kept".into()), "kept");
        assert_eq!(lent_words(String::new(), String::new()), "");
    }

    #[test]
    fn a_failed_read_with_words_or_picks_waits_for_retry() {
        let chat = Reopen::Chat { profile: "default".into() };
        let bare = HistoryView::of(false, false, Some("refused"));
        assert!(!keeps_failed_open(&chat, &bare, false), "nothing typed: the chat shown before comes back");
        assert!(keeps_failed_open(&chat, &bare, true), "typed or picked: it stays, with Retry");
        assert!(keeps_failed_open(&chat, &HistoryView::of(true, false, Some("refused")), false));
        assert!(!keeps_failed_open(&chat, &HistoryView::Skeleton, true), "not failed");
    }

    /// The window holds and applies picks as the core says (`held_picks`): held while the history
    /// is on its way, applied once each in the fixed order once it is in, a refused one dropped.
    #[test]
    fn picks_held_during_a_load_go_once_each_in_order_when_it_lands() {
        use hermes_core::design::{
            HeldPick, HeldPicks, composer_holds_picks, held_picks_hold, held_picks_next, held_picks_settle,
        };
        let mut held = HeldPicks::default();
        assert!(composer_holds_picks(false, held.clone()));
        for pick in [
            HeldPick::Fast { enabled: true },
            HeldPick::Reasoning { effort: "high".into() },
            HeldPick::Model { model: "m".into(), provider: Some("p".into()) },
        ] {
            assert_eq!(compose_route(ComposeKind::Setting, composer_holds_picks(false, held.clone())), ComposeRoute::Hold);
            held = held_picks_hold(held, pick);
        }
        // Landed: Send waits until nothing is held.
        assert!(composer_holds_picks(true, held.clone()));
        let mut sent = Vec::new();
        while let Some(pick) = held_picks_next(held.clone()) {
            sent.push(pick.clone());
            // The answer, applied or refused, settles it either way.
            held = held_picks_settle(held, pick);
        }
        assert_eq!(
            sent,
            vec![
                HeldPick::Model { model: "m".into(), provider: Some("p".into()) },
                HeldPick::Reasoning { effort: "high".into() },
                HeldPick::Fast { enabled: true },
            ]
        );
        assert!(!composer_holds_picks(true, held));
    }

    #[test]
    fn a_bot_shows_its_known_chats_tip_else_the_chat_else_nothing() {
        assert_eq!(bot_preview_id(None), None);
        assert_eq!(bot_preview_id(Some(&session("root", Some("tip")))), Some("tip"));
        assert_eq!(bot_preview_id(Some(&session("root", None))), Some("root"));
        assert_eq!(bot_preview_id(Some(&session("root", Some("")))), Some("root"));
        assert_eq!(bot_preview_id(Some(&session("", None))), None);
    }
}
