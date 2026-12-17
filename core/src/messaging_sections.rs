//! Messaging-platform sections for the sidebar (`apps/ios/Angelos/Model/MessagingSections.swift`):
//! groups a gateway's messaging conversations by platform (`telegram`, `discord`, …), newest
//! platform first and newest rows first, and partitions a platform's rows into Bot DMs, Groups,
//! and Groups with Topics (`apps/desktop/src/app/chat/sidebar/index.tsx:1316-1368`).

use std::{cmp::Reverse, collections::HashMap};

use crate::cron_jobs::{
    cron_run_deliveries_ref, is_cron_session_ref, session_activity_order, CronDelivery,
};
use crate::models::{ProfileSessions, SessionSummary, TopicName};
use crate::sources::{is_messaging_source, normalize_source, session_source_label};

/// Rows shown before "Show More" (desktop's `NON_SESSION_INITIAL_ROWS`, `index.tsx:202`).
pub const MESSAGING_SECTION_INITIAL_ROWS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessagingGroupKind {
    /// 1-on-1 direct message with the bot.
    Direct,
    /// Group / channel without forum topics.
    Group,
    /// Group / channel with forum topics.
    ForumGroup,
}

/// One forum topic as Hermes's settings name it (`TopicName`), on one profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TopicKey {
    pub profile: String,
    pub chat_id: String,
    pub thread_id: String,
}

/// One row inside a messaging platform section (`MessagingSection.Row`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingRow {
    pub profile: String,
    pub session: SessionSummary,
    /// A cron run listed in the chat its job posted to: the job's name, and that chat (the
    /// run's own row names none).
    #[uniffi(default = None)]
    pub cron_job: Option<String>,
    #[uniffi(default = None)]
    pub delivered_chat_id: Option<String>,
    #[uniffi(default = None)]
    pub delivered_thread_id: Option<String>,
}

impl MessagingRow {
    pub fn id(&self) -> &str {
        &self.session.session_id
    }

    pub fn is_cron(&self) -> bool {
        self.cron_job.is_some()
    }

    pub fn chat_id(&self) -> Option<&str> {
        if self.is_cron() {
            self.delivered_chat_id.as_deref()
        } else {
            self.session.chat_id.as_deref()
        }
    }

    pub fn thread_id(&self) -> Option<&str> {
        if self.is_cron() {
            self.delivered_thread_id.as_deref()
        } else {
            self.session.thread_id.as_deref()
        }
    }

    /// What the sidebar shows before the time: "Cron" for a run, the profile when asked.
    pub fn detail(&self, shows_profile: bool) -> Option<String> {
        let mut parts = Vec::new();
        if self.is_cron() {
            parts.push("Cron");
        }
        if shows_profile {
            parts.push(self.profile.as_str());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingTopic {
    pub id: String,
    pub title: String,
    /// The title is the topic's own name (saved in Hermes, or reported by the platform), not the
    /// "Topic #…" stand-in.
    pub named: bool,
    /// The chat the topic is in; `None` when the rows carry no chat id.
    pub chat_id: Option<String>,
    pub profile: String,
    pub rows: Vec<MessagingRow>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingConversationGroup {
    pub id: String,
    pub title: String,
    pub kind: MessagingGroupKind,
    pub rows: Vec<MessagingRow>,
    pub topics: Vec<MessagingTopic>,
}

/// One messaging platform's conversations on a gateway (Telegram, Discord, …).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MessagingSection {
    /// The normalised source id (`telegram`).
    pub source: String,
    /// What desktop calls it (`Telegram`, `iMessage`, `WeChat`; `session_source_label`).
    pub label: String,
    pub rows: Vec<MessagingRow>,
    /// Conversations split into Bot DMs, Groups, and Groups with Topics.
    pub conversations: Vec<MessagingConversationGroup>,
}

/// When a messaging conversation last changed, as its sidebar row tells it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MessagingMark {
    pub updated_at: Option<u64>,
    pub message_count: u32,
}

fn row_activity_order(row: &MessagingRow) -> Reverse<Option<u64>> {
    session_activity_order(&row.session)
}

fn topic_name_map(by_profile: &HashMap<String, Vec<TopicName>>) -> HashMap<TopicKey, String> {
    let mut map = HashMap::new();
    for (profile, names) in by_profile {
        for item in names {
            map.insert(
                TopicKey {
                    profile: profile.clone(),
                    chat_id: item.chat_id.clone(),
                    thread_id: item.thread_id.clone(),
                },
                item.name.clone(),
            );
        }
    }
    map
}

/// Partition a platform's rows into Bot DMs, Groups, and Groups with Topics. A topic is called by
/// the name saved in Hermes, else the one the platform reported, else "General" / "Topic #…".
pub fn build_conversation_groups_with_keys(
    rows: &[MessagingRow],
    topic_names: &HashMap<TopicKey, String>,
) -> Vec<MessagingConversationGroup> {
    let mut chat_order: Vec<String> = Vec::new();
    let mut by_chat: HashMap<String, Vec<MessagingRow>> = HashMap::new();
    for row in rows {
        let session = &row.session;
        let key = if let Some(chat_id) = row.chat_id().map(str::trim).filter(|s| !s.is_empty()) {
            chat_id.to_owned()
        } else if !row.is_cron() {
            if let Some(chat_type) = session
                .chat_type
                .as_deref()
                .map(|s| s.to_lowercase())
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("type:{chat_type}")
            } else {
                "direct".to_owned()
            }
        } else {
            "direct".to_owned()
        };
        if !by_chat.contains_key(&key) {
            chat_order.push(key.clone());
        }
        by_chat.entry(key).or_default().push(row.clone());
    }

    let mut groups = Vec::new();
    for chat_key in chat_order {
        let Some(chat_rows) = by_chat.remove(&chat_key) else { continue };
        // A cron run's own row says nothing about the chat it was posted to.
        let chat_own: Vec<&MessagingRow> = chat_rows.iter().filter(|r| !r.is_cron()).collect();
        let first_session = chat_own.first().map(|r| &r.session);
        let chat_type = first_session
            .and_then(|s| s.chat_type.as_deref())
            .map(|s| s.to_lowercase())
            .map(|s| s.trim().to_owned());
        let is_negative_chat_id = chat_key.starts_with('-');
        let is_group_type = matches!(chat_type.as_deref(), Some("group" | "supergroup" | "channel"));
        let is_group = is_group_type || is_negative_chat_id;

        let has_topics = chat_rows
            .iter()
            .any(|r| r.thread_id().map(str::trim).is_some_and(|t| !t.is_empty()));

        let chat_name = chat_own
            .iter()
            .filter_map(|r| r.session.chat_name.as_deref().map(str::trim))
            .find(|s| !s.is_empty());
        let group_title = match chat_name {
            Some(name) => name.to_owned(),
            None if chat_own.is_empty() => format!("Chat {chat_key}"),
            None if is_group => "Group".to_owned(),
            None => "Direct Messages".to_owned(),
        };

        let mut sorted_chat_rows = chat_rows.clone();
        sorted_chat_rows.sort_by_key(row_activity_order);

        if has_topics {
            let mut thread_order: Vec<String> = Vec::new();
            let mut by_thread: HashMap<String, Vec<MessagingRow>> = HashMap::new();
            for row in chat_rows {
                let tid = row.thread_id().map(str::trim).filter(|t| !t.is_empty());
                let thread_key = tid.unwrap_or("1").to_owned();
                if !by_thread.contains_key(&thread_key) {
                    thread_order.push(thread_key.clone());
                }
                by_thread.entry(thread_key).or_default().push(row);
            }
            let chat_id = (chat_key != "direct" && !chat_key.starts_with("type:")).then(|| chat_key.clone());
            let mut topics: Vec<MessagingTopic> = thread_order
                .into_iter()
                .filter_map(|thread_id| {
                    let mut thread_rows = by_thread.remove(&thread_id)?;
                    let profile = thread_rows.first().map(|r| r.profile.clone()).unwrap_or_default();
                    let saved = chat_id.as_ref().and_then(|cid| {
                        topic_names
                            .get(&TopicKey {
                                profile: profile.clone(),
                                chat_id: cid.clone(),
                                thread_id: thread_id.clone(),
                            })
                            .cloned()
                    });
                    let reported = thread_rows
                        .iter()
                        .filter(|r| !r.is_cron())
                        .filter_map(|r| r.session.thread_name.as_deref().map(str::trim))
                        .find(|s| !s.is_empty())
                        .map(str::to_owned);
                    let name = saved.or(reported);
                    let named = name.is_some();
                    let title = name.unwrap_or_else(|| {
                        if thread_id == "1" {
                            "General".to_owned()
                        } else {
                            format!("Topic #{thread_id}")
                        }
                    });
                    thread_rows.sort_by_key(row_activity_order);
                    Some(MessagingTopic {
                        id: thread_id,
                        title,
                        named,
                        chat_id: chat_id.clone(),
                        profile,
                        rows: thread_rows,
                    })
                })
                .collect();
            topics.sort_by(|a, b| {
                let lhs = a.rows.first().map(row_activity_order).unwrap_or_default();
                let rhs = b.rows.first().map(row_activity_order).unwrap_or_default();
                lhs.cmp(&rhs).then_with(|| a.title.cmp(&b.title))
            });

            groups.push(MessagingConversationGroup {
                id: chat_key,
                title: group_title,
                kind: MessagingGroupKind::ForumGroup,
                rows: sorted_chat_rows,
                topics,
            });
        } else if is_group {
            groups.push(MessagingConversationGroup {
                id: chat_key,
                title: group_title,
                kind: MessagingGroupKind::Group,
                rows: sorted_chat_rows,
                topics: Vec::new(),
            });
        } else {
            groups.push(MessagingConversationGroup {
                id: chat_key,
                title: group_title,
                kind: MessagingGroupKind::Direct,
                rows: sorted_chat_rows,
                topics: Vec::new(),
            });
        }
    }

    groups.sort_by(|a, b| {
        let lhs = a.rows.first().map(row_activity_order).unwrap_or_default();
        let rhs = b.rows.first().map(row_activity_order).unwrap_or_default();
        lhs.cmp(&rhs).then_with(|| a.title.cmp(&b.title))
    });
    groups
}

/// Build messaging platform sections from `ProfileSessions` groups, optional per-profile topic
/// names, and optional per-profile cron deliveries (`MessagingSection.sections` +
/// `HermesAppModel.messagingSections`, which filters out pinned messaging rows).
pub fn messaging_sections_with_keys(
    groups: &[ProfileSessions],
    topic_names: &HashMap<TopicKey, String>,
    cron: &HashMap<String, Vec<CronDelivery>>,
) -> Vec<MessagingSection> {
    let mut source_order: Vec<String> = Vec::new();
    let mut by_source: HashMap<String, Vec<MessagingRow>> = HashMap::new();
    for group in groups {
        for session in &group.messaging {
            if session.pinned {
                continue;
            }
            let Some(source) = normalize_source(session.source.as_deref()) else { continue };
            if !is_messaging_source(Some(source.clone())) {
                continue;
            }
            if !by_source.contains_key(&source) {
                source_order.push(source.clone());
            }
            by_source.entry(source).or_default().push(MessagingRow {
                profile: group.profile.name.clone(),
                session: session.clone(),
                cron_job: None,
                delivered_chat_id: None,
                delivered_thread_id: None,
            });
        }
        let deliveries = cron.get(&group.profile.name).map(Vec::as_slice).unwrap_or(&[]);
        if deliveries.is_empty() {
            continue;
        }
        for run in group.sessions.iter().filter(|s| is_cron_session_ref(s)) {
            for target in cron_run_deliveries_ref(run, deliveries) {
                if is_messaging_source(Some(target.platform.clone())) {
                    let platform =
                        normalize_source(Some(&target.platform)).unwrap_or_else(|| target.platform.clone());
                    if !by_source.contains_key(&platform) {
                        source_order.push(platform.clone());
                    }
                    by_source.entry(platform).or_default().push(MessagingRow {
                        profile: group.profile.name.clone(),
                        session: run.clone(),
                        cron_job: Some(target.job_name.clone()),
                        delivered_chat_id: Some(target.chat_id.clone()),
                        delivered_thread_id: target.thread_id.clone(),
                    });
                }
            }
        }
    }

    let mut sections: Vec<MessagingSection> = source_order
        .into_iter()
        .filter_map(|source| {
            let mut rows = by_source.remove(&source)?;
            rows.sort_by_key(row_activity_order);
            let label = session_source_label(Some(source.clone())).unwrap_or_else(|| source.clone());
            let conversations = build_conversation_groups_with_keys(&rows, topic_names);
            Some(MessagingSection {
                source,
                label,
                rows,
                conversations,
            })
        })
        .collect();

    sections.sort_by(|a, b| {
        let lhs = a.rows.first().map(row_activity_order).unwrap_or_default();
        let rhs = b.rows.first().map(row_activity_order).unwrap_or_default();
        lhs.cmp(&rhs).then_with(|| a.source.cmp(&b.source))
    });
    sections
}

#[uniffi::export]
pub fn messaging_section_initial_rows() -> u32 {
    MESSAGING_SECTION_INITIAL_ROWS
}

#[uniffi::export]
pub fn messaging_row_detail(row: MessagingRow, shows_profile: bool) -> Option<String> {
    row.detail(shows_profile)
}

#[uniffi::export]
pub fn messaging_mark(row: SessionSummary) -> MessagingMark {
    MessagingMark {
        updated_at: row.updated_at,
        message_count: row.message_count,
    }
}

#[uniffi::export]
pub fn build_messaging_conversation_groups(
    rows: Vec<MessagingRow>,
    topic_names: HashMap<String, Vec<TopicName>>,
) -> Vec<MessagingConversationGroup> {
    let keys = topic_name_map(&topic_names);
    build_conversation_groups_with_keys(&rows, &keys)
}

#[uniffi::export]
pub fn messaging_sections(
    groups: Vec<ProfileSessions>,
    topic_names: HashMap<String, Vec<TopicName>>,
    cron: HashMap<String, Vec<CronDelivery>>,
) -> Vec<MessagingSection> {
    let keys = topic_name_map(&topic_names);
    messaging_sections_with_keys(&groups, &keys, &cron)
}

/// The sidebar row of a messaging conversation; `None` for the app's own sessions (`MessagingSections.swift:236-243`).
#[uniffi::export]
pub fn messaging_row_for_session(groups: Vec<ProfileSessions>, session_id: String) -> Option<SessionSummary> {
    for group in groups {
        if let Some(row) = group
            .messaging
            .into_iter()
            .find(|r| r.session_id == session_id && is_messaging_source(r.source.clone()))
        {
            return Some(row);
        }
    }
    None
}

/// The messaging platform a session belongs to (`Telegram`), when the sidebar listed it as a
/// messaging conversation; `None` for the app's own sessions (`MessagingSections.swift:247-249`).
#[uniffi::export]
pub fn messaging_platform_for_session(groups: Vec<ProfileSessions>, session_id: String) -> Option<String> {
    messaging_row_for_session(groups, session_id).and_then(|r| session_source_label(r.source))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProfileSummary;

    fn summary(id: &str, source: Option<&str>, updated: u64, profile: &str) -> SessionSummary {
        SessionSummary {
            session_id: id.into(),
            profile: profile.into(),
            title: Some(id.to_uppercase()),
            updated_at: Some(updated),
            started_at: Some(1),
            message_count: 2,
            running: false,
            preview: Some("last words".into()),
            model: None,
            source: source.map(str::to_owned),
            lineage_root_id: None,
            chat_id: None,
            chat_type: None,
            chat_name: None,
            thread_id: None,
            thread_name: None,
            pinned: false,
            unread: false,
            archived: false,
            ended: false,
        }
    }

    #[test]
    fn messaging_conversations_group_by_platform_with_desktops_labels_newest_first() {
        let mut unknown = summary("tg-unknown", Some("telegram"), 400, "default");
        unknown.updated_at = None;
        unknown.started_at = Some(400);
        let groups = vec![
            ProfileSessions {
                profile: ProfileSummary::named("default", true),
                sessions: Vec::new(),
                error: None,
                messaging: vec![
                    unknown,
                    summary("tg1", Some("telegram"), 100, "default"),
                    summary("dc1", Some("discord"), 300, "default"),
                    summary("tg2", Some(" Telegram"), 200, "default"),
                    summary("odd", Some("gui"), 999, "default"),
                ],
                messaging_error: None,
            },
            ProfileSessions {
                profile: ProfileSummary::named("work", false),
                sessions: Vec::new(),
                error: None,
                messaging: vec![
                    summary("wa1", Some("whatsapp"), 50, "work"),
                    summary("im1", Some("bluebubbles"), 10, "work"),
                ],
                messaging_error: None,
            },
        ];
        let sections = messaging_sections(groups, HashMap::new(), HashMap::new());
        assert_eq!(
            sections.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
            vec!["Discord", "Telegram", "WhatsApp", "iMessage"],
            "newest platform first; a non-platform row is left out"
        );
        assert_eq!(
            sections[1].rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg2", "tg1", "tg-unknown"],
            "rows newest first within a platform"
        );
        assert_eq!(sections[2].rows.first().map(|r| r.profile.as_str()), Some("work"));
    }

    #[test]
    fn telegram_conversations_split_bot_dms_groups_and_topics_showing_full_session_history() {
        let chat = |id: &str, title: &str, updated: u64, started: u64, count: u32, preview: &str, chat_id: &str, chat_type: &str, chat_name: &str, thread_id: Option<&str>, thread_name: Option<&str>| SessionSummary {
            session_id: id.into(),
            profile: "default".into(),
            title: Some(title.into()),
            updated_at: Some(updated),
            started_at: Some(started),
            message_count: count,
            running: false,
            preview: Some(preview.into()),
            model: None,
            source: Some("telegram".into()),
            lineage_root_id: None,
            chat_id: Some(chat_id.into()),
            chat_type: Some(chat_type.into()),
            chat_name: Some(chat_name.into()),
            thread_id: thread_id.map(str::to_owned),
            thread_name: thread_name.map(str::to_owned),
            pinned: false,
            unread: false,
            archived: false,
            ended: false,
        };
        let dm_session_1 = chat("tg-dm-1", "DM Old", 100, 90, 5, "old dm", "111", "dm", "Alice", None, None);
        let dm_session_2 = chat("tg-dm-2", "DM New", 200, 190, 3, "new dm", "111", "dm", "Alice", None, None);
        let group_session_1 = chat("tg-grp-1", "Group Session 1", 150, 140, 10, "grp 1", "-1001", "group", "Hermes Dev", None, None);
        let group_session_2 = chat("tg-grp-2", "Group Session 2", 250, 240, 8, "grp 2", "-1001", "group", "Hermes Dev", None, None);
        let topic_general_1 = chat("tg-forum-gen-1", "General 1", 120, 110, 4, "gen 1", "-1002", "supergroup", "Hermes Community", Some("1"), Some("General"));
        let topic_support_1 = chat("tg-forum-sup-1", "Support Old", 130, 125, 6, "sup 1", "-1002", "supergroup", "Hermes Community", Some("42"), Some("Support"));
        let topic_support_2 = chat("tg-forum-sup-2", "Support New", 300, 290, 2, "sup 2", "-1002", "supergroup", "Hermes Community", Some("42"), Some("Support"));

        let groups = vec![ProfileSessions {
            profile: ProfileSummary::named("default", true),
            sessions: Vec::new(),
            error: None,
            messaging: vec![
                dm_session_1,
                dm_session_2,
                group_session_1,
                group_session_2,
                topic_general_1,
                topic_support_1,
                topic_support_2,
            ],
            messaging_error: None,
        }];

        let sections = messaging_sections(groups, HashMap::new(), HashMap::new());
        assert_eq!(sections.len(), 1);
        let telegram = &sections[0];
        assert_eq!(telegram.source, "telegram");
        assert_eq!(telegram.label, "Telegram");
        assert_eq!(telegram.rows.len(), 7);
        assert_eq!(telegram.conversations.len(), 3);

        let forum_group = &telegram.conversations[0];
        assert_eq!(forum_group.title, "Hermes Community");
        assert_eq!(forum_group.kind, MessagingGroupKind::ForumGroup);
        assert_eq!(
            forum_group.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg-forum-sup-2", "tg-forum-sup-1", "tg-forum-gen-1"]
        );
        assert_eq!(forum_group.topics.len(), 2);

        let support_topic = &forum_group.topics[0];
        assert_eq!(support_topic.title, "Support");
        assert_eq!(support_topic.id, "42");
        assert_eq!(
            support_topic.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg-forum-sup-2", "tg-forum-sup-1"]
        );

        let general_topic = &forum_group.topics[1];
        assert_eq!(general_topic.title, "General");
        assert_eq!(general_topic.id, "1");
        assert_eq!(
            general_topic.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg-forum-gen-1"]
        );

        let dev_group = &telegram.conversations[1];
        assert_eq!(dev_group.title, "Hermes Dev");
        assert_eq!(dev_group.kind, MessagingGroupKind::Group);
        assert_eq!(
            dev_group.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg-grp-2", "tg-grp-1"]
        );
        assert!(dev_group.topics.is_empty());

        let dm = &telegram.conversations[2];
        assert_eq!(dm.title, "Alice");
        assert_eq!(dm.kind, MessagingGroupKind::Direct);
        assert_eq!(
            dm.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["tg-dm-2", "tg-dm-1"]
        );
        assert!(dm.topics.is_empty());
    }

    #[test]
    fn a_cron_run_is_listed_in_the_topic_its_job_posts_to_and_saved_topic_names_apply() {
        let mut topic_row = summary("tg1", Some("telegram"), 1000, "default");
        topic_row.title = Some("Prices".into());
        topic_row.started_at = Some(900);
        topic_row.chat_id = Some("-1003".into());
        topic_row.chat_type = Some("group".into());
        topic_row.chat_name = Some("Forum".into());
        topic_row.thread_id = Some("1678".into());

        let mut run = summary("local-abc", Some("cron"), 2000, "default");
        run.title = Some("Price watch · Nov 11 20:05".into());
        run.started_at = Some(1990);

        let mut other = summary("local-def", Some("cron"), 2100, "default");
        other.title = Some("Something else · Nov 11 20:06".into());
        other.started_at = Some(2090);

        let groups = vec![ProfileSessions {
            profile: ProfileSummary::named("default", true),
            sessions: vec![run, other],
            error: None,
            messaging: vec![topic_row],
            messaging_error: None,
        }];
        let mut cron = HashMap::new();
        cron.insert(
            "default".to_owned(),
            vec![CronDelivery {
                job_id: "a1".into(),
                job_name: "Price watch".into(),
                title_base: "Price watch".into(),
                platform: "telegram".into(),
                chat_id: "-1003".into(),
                thread_id: Some("1678".into()),
            }],
        );
        let mut topic_names = HashMap::new();
        topic_names.insert(
            "default".to_owned(),
            vec![TopicName {
                chat_id: "-1003".into(),
                thread_id: "1678".into(),
                name: "Sandboxing".into(),
            }],
        );

        let sections = messaging_sections(groups.clone(), topic_names, cron.clone());
        let conv = &sections[0].conversations[0];
        assert_eq!(conv.title, "Forum", "a run does not rename the chat");
        let topic = &conv.topics[0];
        assert_eq!(topic.title, "Sandboxing");
        assert!(topic.named);
        assert_eq!(
            topic.rows.iter().map(|r| r.id()).collect::<Vec<_>>(),
            vec!["local-abc", "tg1"]
        );
        assert_eq!(topic.rows[0].detail(false).as_deref(), Some("Cron"));
        assert_eq!(topic.rows[0].detail(true).as_deref(), Some("Cron · default"));

        // When topic name is cleared/absent, falls back to "Topic #1678".
        let fallback_sections = messaging_sections(groups, HashMap::new(), cron);
        let fallback_topic = &fallback_sections[0].conversations[0].topics[0];
        assert_eq!(fallback_topic.title, "Topic #1678");
        assert!(!fallback_topic.named);
    }
}
