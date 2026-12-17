//! Pure, GPUI-free logic for the desktop bot avatar row, search filtering, and sidebar tab
//! recovery. Which bots the row shows, its marks and the bot-mark colours are the core's
//! (`hermes_core::design`), shared with the phones.

use hermes_core::{
    BotAppearance, BotRowStatus, RosterBot, bot_appearance, bot_display_name, bot_subtitle,
    is_stock_default_bot, visible_bot_row_bots,
};

/// Sidebar tabs in the segmented strip (Bots tab is removed; persisted "Bots" recovers to "Chats").
pub const SIDEBAR_TAB_LABELS: [&str; 3] = ["Chats", "Projects", "Telegram"];

/// Recovers a persisted sidebar tab label, falling back to `"Chats"` for `"Bots"` or unknown.
pub fn recover_sidebar_tab(label: &str) -> &'static str {
    SIDEBAR_TAB_LABELS
        .into_iter()
        .find(|&tab| tab == label)
        .unwrap_or("Chats")
}

/// Search filter for the retained All Bots sheet (matches name, display name, description, subtitle).
pub fn bot_matches_search(bot: &RosterBot, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let display = bot_display_name(bot.clone(), false).to_lowercase();
    let name = bot.name().to_lowercase();
    let subtitle = bot_subtitle(bot.clone()).to_lowercase();
    let desc = bot
        .meta()
        .and_then(|m| m.description.as_deref())
        .unwrap_or_default()
        .to_lowercase();
    query.split_whitespace().all(|word| {
        display.contains(word)
            || name.contains(word)
            || subtitle.contains(word)
            || desc.contains(word)
    })
}

/// Gateway-qualified item model for a bot in the desktop row.
#[derive(Clone, Debug, PartialEq)]
pub struct BotRowItem {
    /// Gateway-qualified ID (`"{gateway_id}::{profile_name}"`).
    pub id: String,
    pub gateway_id: String,
    pub profile_name: String,
    pub display_name: String,
    pub status: BotRowStatus,
    pub appearance: BotAppearance,
    pub is_stock_default: bool,
    pub has_avatar: bool,
}

/// The row's items for the `gateway_id`'s roster, in `visible_bot_row_bots` order.
pub fn build_bot_row_items(
    bots: Vec<RosterBot>,
    gateway_id: &str,
    status_for: impl Fn(&RosterBot) -> BotRowStatus,
) -> Vec<BotRowItem> {
    visible_bot_row_bots(bots, vec![gateway_id.to_owned()])
        .into_iter()
        .map(|bot| {
            let is_stock_default = is_stock_default_bot(bot.clone());
            let appearance = bot_appearance(bot.clone());
            let status = status_for(&bot);
            BotRowItem {
                id: bot.id(),
                gateway_id: bot.gateway_id.clone(),
                profile_name: bot.name().to_owned(),
                display_name: bot_display_name(bot.clone(), false),
                status,
                appearance,
                is_stock_default,
                has_avatar: bot.profile.has_avatar,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::{BotMeta, BotSession, ProfileSummary};

    fn make_bot(
        gateway_id: &str,
        name: &str,
        pinned: bool,
        hidden: bool,
        custom: bool,
        activity_s: Option<f64>,
    ) -> RosterBot {
        RosterBot {
            gateway_id: gateway_id.into(),
            gateway_name: "gw".into(),
            profile: ProfileSummary {
                name: name.into(),
                display_name: None,
                is_default: name == "default",
                model: None,
                provider: None,
                description: None,
                path: None,
                has_avatar: false,
                previous_names: Vec::new(),
                canonical_session: activity_s.map(|last_active| BotSession {
                    id: format!("sess-{name}"),
                    resolved_id: None,
                    title: None,
                    root_title: None,
                    preview: None,
                    last_active: Some(last_active),
                    message_count: None,
                    live_message_count: None,
                }),
                last_session: None,
                bot_meta: Some(BotMeta {
                    pinned,
                    hidden,
                    custom,
                    ..Default::default()
                }),
                ui_meta_json: None,
                bot_meta_revision: None,
            },
            hermes_handle_taken: false,
            reachable: true,
        }
    }

    #[test]
    fn sidebar_tab_recovery_maps_bots_and_unknown_to_chats() {
        assert_eq!(recover_sidebar_tab("Chats"), "Chats");
        assert_eq!(recover_sidebar_tab("Projects"), "Projects");
        assert_eq!(recover_sidebar_tab("Telegram"), "Telegram");
        assert_eq!(recover_sidebar_tab("Bots"), "Chats");
        assert_eq!(recover_sidebar_tab("Archived"), "Chats");
        assert_eq!(recover_sidebar_tab(""), "Chats");
    }

    #[test]
    fn hidden_filtered_and_status_never_reorders() {
        let bots = vec![
            make_bot("gw-1", "default", false, false, false, Some(100.0)),
            make_bot("gw-1", "Atlas", true, false, false, Some(50.0)),
            make_bot("gw-1", "HiddenBot", true, true, false, Some(999.0)),
            make_bot("gw-1", "Musa", false, false, false, Some(300.0)),
        ];
        let items = build_bot_row_items(bots, "gw-1", |bot| match bot.name() {
            "default" => BotRowStatus {
                unread: true,
                working: true,
                ..Default::default()
            },
            _ => BotRowStatus::default(),
        });
        let names: Vec<&str> = items.iter().map(|i| i.profile_name.as_str()).collect();
        // Pinned Atlas first, then Musa (300s), then default (100s); HiddenBot excluded;
        // default's working+unread status does NOT pull it ahead of Atlas or Musa.
        assert_eq!(names, vec!["Atlas", "Musa", "default"]);
        assert_eq!(items[0].id, "gw-1::Atlas");
        assert_eq!(items[1].id, "gw-1::Musa");
        assert_eq!(items[2].id, "gw-1::default");
    }

    #[test]
    fn search_matches_name_and_description() {
        let mut bot = make_bot("gw-1", "Atlas", false, false, false, None);
        bot.profile.bot_meta.as_mut().unwrap().description = Some("Home ops".into());
        assert!(bot_matches_search(&bot, ""));
        assert!(bot_matches_search(&bot, "atlas"));
        assert!(bot_matches_search(&bot, "home ops"));
        assert!(!bot_matches_search(&bot, "ledger"));
    }
}
