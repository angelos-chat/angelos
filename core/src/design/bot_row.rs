//! The bots row above the chat list (spec §4): which bots it shows and in what order, whether it
//! shows at all, and which marks a ball's live state draws. Pure; each app calls it when its
//! roster or a bot's state changes, never while drawing.

use std::collections::HashSet;

use crate::bots::{bot_roster_ordered, bot_roster_prefer_reachable, RosterBot};

/// A bot's live state, marked on its ball in place (spec §4): a state never moves the ball.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, uniffi::Record)]
pub struct BotRowStatus {
    /// This bot's chat is the selected chat.
    #[uniffi(default = false)]
    pub open: bool,
    /// Its chat is running a turn.
    #[uniffi(default = false)]
    pub working: bool,
    /// It has activity the user has not seen.
    #[uniffi(default = false)]
    pub unread: bool,
    /// It waits on the user: a pending approval or clarify question.
    #[uniffi(default = false)]
    pub needs_you: bool,
    #[uniffi(default = false)]
    pub error: bool,
    /// Unix milliseconds, zero when activity is unknown.
    #[uniffi(default = 0)]
    pub activity_ms: i64,
}

/// Retained for clients projecting row state. Faces have no rings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BotRingKind {
    None,
}

impl BotRowStatus {
    pub fn ring_kind(self) -> BotRingKind {
        BotRingKind::None
    }

    /// Whether the name under the ball is in TEXT and medium weight: the bot has a state. Being
    /// open alone is not one.
    pub fn is_hot(self) -> bool {
        self.working || self.unread || self.needs_you
    }
}

/// `BotRowStatus::ring_kind` for the phones.
#[uniffi::export]
pub fn bot_row_ring_kind(status: BotRowStatus) -> BotRingKind {
    status.ring_kind()
}

/// `BotRowStatus::is_hot` for the phones.
#[uniffi::export]
pub fn bot_row_is_hot(status: BotRowStatus) -> bool {
    status.is_hot()
}

/// The row's bots, as the old Bots pane listed them by default: a bot an unreachable gateway still
/// lists under a name a reachable one also has gives way to it (`bot_roster_prefer_reachable`,
/// over the whole roster), then roster order (`bot_roster_ordered`: pinned first, then the latest
/// activity, ties as given), without the hidden bots and those of gateways not listed. Takes no
/// state, so a running, unread or waiting bot is never pulled forward.
#[uniffi::export]
pub fn visible_bot_row_bots(
    roster: Vec<RosterBot>,
    listed_gateway_ids: Vec<String>,
) -> Vec<RosterBot> {
    let listed: HashSet<String> = listed_gateway_ids.into_iter().collect();
    bot_roster_ordered(bot_roster_prefer_reachable(roster))
        .into_iter()
        .filter(|bot| !bot.is_hidden() && listed.contains(&bot.gateway_id))
        .collect()
}

/// Whether the row shows over `visible_bots` (`visible_bot_row_bots`): only when some bot is not
/// the stock default, so a lone uncustomised default bot (and the New ball) shows no row.
#[uniffi::export]
pub fn should_show_bot_row(visible_bots: Vec<RosterBot>) -> bool {
    visible_bots.iter().any(|bot| !is_stock_default(bot))
}

/// Whether `bot` is the uncustomised default bot, drawn with the theme's text and window colours.
#[uniffi::export]
pub fn is_stock_default_bot(bot: RosterBot) -> bool {
    is_stock_default(&bot)
}

pub(crate) fn is_stock_default(bot: &RosterBot) -> bool {
    bot.is_default() && !bot.meta().is_some_and(|meta| meta.custom)
}

/// Only a desktop profile fold already identifies the owner. Source icons take
/// precedence over faces. Unread and pin marks have their own positions.
#[derive(Clone, Copy, PartialEq, Eq, Debug, uniffi::Enum)]
pub enum ChatRowMark {
    Plain,
    Face,
    Calendar,
    Mail,
}

#[uniffi::export]
pub fn chat_row_mark(
    profile: String,
    source: Option<String>,
    status: BotRowStatus,
    in_profile_fold: bool,
) -> ChatRowMark {
    let name = profile.trim();
    let default = name.is_empty() || name.eq_ignore_ascii_case("default");
    if source
        .as_deref()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("cron"))
    {
        ChatRowMark::Calendar
    } else if crate::sources::is_messaging_source(source) {
        ChatRowMark::Mail
    } else if status.working || status.needs_you || status.error || (!default && !in_profile_fold) {
        ChatRowMark::Face
    } else {
        ChatRowMark::Plain
    }
}

#[test]
fn inline_chat_marks_distinguish_owner_live_state_and_source() {
    use ChatRowMark::*;
    let idle = BotRowStatus {
        unread: true,
        ..Default::default()
    };
    for name in ["", " Default "] {
        assert_eq!(chat_row_mark(name.into(), None, idle, false), Plain);
    }
    assert_eq!(chat_row_mark("ops".into(), None, idle, false), Face);
    assert_eq!(chat_row_mark("ops".into(), None, idle, true), Plain);
    for status in [
        BotRowStatus {
            working: true,
            ..idle
        },
        BotRowStatus {
            needs_you: true,
            ..idle
        },
        BotRowStatus {
            error: true,
            ..idle
        },
    ] {
        assert_eq!(chat_row_mark("default".into(), None, status, true), Face);
        assert_eq!(
            chat_row_mark("ops".into(), Some(" CRON ".into()), status, false),
            Calendar
        );
        assert_eq!(
            chat_row_mark("ops".into(), Some("Telegram".into()), status, false),
            Mail
        );
    }
}

/// The pinned Bot Chat always uses the existing open-or-create action, even when
/// missing from the list. Keep the remaining sessions local to this bot and gateway.
#[uniffi::export]
pub fn bot_other_chats(
    bot: RosterBot,
    mut rows: Vec<crate::SessionSummary>,
) -> Vec<crate::SessionSummary> {
    let ids = bot.canonical_ids();
    rows.retain(|row| {
        row.profile == bot.name()
            && !ids.contains(&row.session_id)
            && row.title.as_deref().map(str::trim) != Some(crate::bots::BOT_CHAT_TITLE)
    });
    rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at.or(row.started_at)));
    rows
}
