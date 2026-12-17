//! Pure share-to-Angelos presentation rules shared by Android, iOS and macOS desktop:
//! destination list filtering/ordering (variant A), accent- and case-insensitive search,
//! shared item classification, 25 MiB size enforcement, composer payload construction, and
//! preview summary copy.
//!
//! Pure and exported through UniFFI; no I/O, no clock, no network.

use std::collections::{HashMap, HashSet};

use url::Url;

use crate::bots::{bot_display_name, RosterBot};
use crate::composer::{attachment_mime, MAX_ATTACHMENT_BYTES};
use crate::cron_jobs::is_cron_session;
use crate::models::{ProjectNode, SessionSummary};

/// Default cap on the Recent list in the share picker.
pub const SHARE_MAX_RECENT: u32 = 30;

/// Default cap on the Projects section in the share picker (P1: top 3 by last activity, then "All projects").
pub const SHARE_MAX_PROJECTS: u32 = 3;

/// Quiet notice shown in the chat composer after landing shared content.
pub const SHARE_LANDED_NOTICE: &str = "Added from Share · not sent. Review, then send.";

/// Flag text on a preview row that exceeds `MAX_ATTACHMENT_BYTES`.
pub const SHARE_TOO_LARGE_REASON: &str = "Too large · not added";

/// One chat row in the share picker's Recent / search results list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareChatDestination {
    pub session_id: String,
    pub profile: String,
    pub title: String,
    pub bot_label: String,
    pub updated_at: Option<u64>,
    pub running: bool,
    #[uniffi(default = None)]
    pub project_id: Option<String>,
    #[uniffi(default = None)]
    pub project_name: Option<String>,
    #[uniffi(default = false)]
    pub project_matched: bool,
}

/// One project row in the share picker's Projects section (P1).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareProjectDestination {
    pub project_id: String,
    pub name: String,
    pub path: Option<String>,
    pub chat_count: u32,
    pub last_active: Option<u64>,
    pub count_label: String,
}

/// One bot in the share picker's Bots row or search results.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareBotDestination {
    pub profile: String,
    pub label: String,
    pub is_default: bool,
    pub canonical_session_id: Option<String>,
    pub last_active_at: Option<u64>,
}

/// Destination list for variant A + P1 of the share picker (active gateway only).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareDestinationList {
    pub recent: Vec<ShareChatDestination>,
    pub total_recent_count: u32,
    pub bots: Vec<ShareBotDestination>,
    pub is_search: bool,
    #[uniffi(default = [])]
    pub projects: Vec<ShareProjectDestination>,
    #[uniffi(default = 0)]
    pub total_project_count: u32,
    #[uniffi(default = false)]
    pub has_more_projects: bool,
}

/// Classification of one shared item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShareItemKind {
    Image,
    Document,
    OtherFile,
    Text,
    Link,
}

/// Raw item received from the OS share sheet or macOS Services pasteboard.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RawShareItem {
    /// Stable identifier (or local path / key) preserved on accepted attachments.
    pub id: String,
    #[uniffi(default = None)]
    pub filename: Option<String>,
    #[uniffi(default = None)]
    pub mime_type: Option<String>,
    #[uniffi(default = None)]
    pub size_bytes: Option<u64>,
    #[uniffi(default = None)]
    pub text: Option<String>,
    #[uniffi(default = None)]
    pub url: Option<String>,
    #[uniffi(default = None)]
    pub title: Option<String>,
}

/// One row in the share picker's preview card (including items rejected for size).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SharePreviewItem {
    pub id: String,
    pub kind: ShareItemKind,
    pub display_name: String,
    pub subtitle: String,
    pub mime_type: String,
    pub size_bytes: Option<u64>,
    pub too_large: bool,
    pub rejected_reason: Option<String>,
    pub url_host: Option<String>,
}

/// An accepted file attachment ready to land in the composer.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareAttachment {
    pub id: String,
    pub kind: ShareItemKind,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

/// Prepared payload from the shared items: preview rows, accepted attachments, joined text,
/// and summary/error copy.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SharePayload {
    pub preview_items: Vec<SharePreviewItem>,
    pub attachments: Vec<ShareAttachment>,
    pub composer_text: String,
    pub summary_title: String,
    pub summary_subtitle: String,
    pub error_banner: Option<String>,
    pub rejected_count: u32,
    pub has_sendable_content: bool,
}

/// Build the variant A destination list for the active gateway's sessions and bots.
///
/// - Recent: newest first, excluding archived chats and cron runs, capped at `max_recent`
///   (defaults to `SHARE_MAX_RECENT` = 30 when 0).
/// - Bots: default Hermes first, then the remaining non-hidden bots in their existing order.
/// - Search (`query` non-blank): filters chats by title and owner bot name, and bots by label
///   or profile name, case- and accent-insensitive (`cré` matches `crédito`).
#[uniffi::export]
pub fn share_destinations(
    sessions: Vec<SessionSummary>,
    bots: Vec<RosterBot>,
    query: String,
    max_recent: u32,
) -> ShareDestinationList {
    share_destinations_with_projects(sessions, bots, Vec::new(), query, max_recent, SHARE_MAX_PROJECTS)
}

/// Build the P1 destination list for the active gateway's sessions, bots, and projects.
///
/// - Projects: active non-"No project" entries sorted by `last_active` descending, capped at
///   `max_projects` (defaults to `SHARE_MAX_PROJECTS` = 3) when not searching, with
///   `has_more_projects` signalling the "All projects" row.
/// - Recent: newest first, excluding archived chats and cron runs, tagged with their project
///   name when they belong to a project, capped at `max_recent` (defaults to 30).
/// - Search (`query` non-blank): matches project names, chat titles, owner bots, and a chat's
///   project name (setting `project_matched = true` when the project name matched).
#[uniffi::export]
pub fn share_destinations_with_projects(
    sessions: Vec<SessionSummary>,
    bots: Vec<RosterBot>,
    projects: Vec<ProjectNode>,
    query: String,
    max_recent: u32,
    max_projects: u32,
) -> ShareDestinationList {
    let cap = if max_recent == 0 {
        SHARE_MAX_RECENT as usize
    } else {
        max_recent as usize
    };
    let project_cap = if max_projects == 0 {
        SHARE_MAX_PROJECTS as usize
    } else {
        max_projects as usize
    };

    // Map session_id -> (project_id, project_name) for active real projects (excluding "No project").
    let mut session_project: HashMap<String, (String, String)> = HashMap::new();
    let mut project_rows: Vec<ShareProjectDestination> = Vec::new();
    for p in &projects {
        if p.is_no_project {
            continue;
        }
        let id = p.id.trim();
        let name = p.label.trim();
        if id.is_empty() || name.is_empty() {
            continue;
        }
        for sid in &p.session_ids {
            session_project.insert(sid.clone(), (id.to_owned(), name.to_owned()));
        }
        project_rows.push(ShareProjectDestination {
            project_id: id.to_owned(),
            name: name.to_owned(),
            path: p.path.clone().filter(|s| !s.trim().is_empty()),
            chat_count: p.session_count,
            last_active: p.last_active,
            count_label: share_project_chat_count_label(p.session_count),
        });
    }
    project_rows.sort_by(|a, b| {
        b.last_active
            .unwrap_or(0)
            .cmp(&a.last_active.unwrap_or(0))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.project_id.cmp(&b.project_id))
    });

    // Order bots: default Hermes first, then the rest in their existing order; skip hidden.
    let visible_bots: Vec<&RosterBot> = bots.iter().filter(|b| !b.is_hidden()).collect();
    let mut ordered_bots: Vec<ShareBotDestination> = Vec::with_capacity(visible_bots.len());
    let mut bot_labels: HashMap<String, String> = HashMap::new();

    for pass_default in [true, false] {
        for bot in &visible_bots {
            if bot.is_default() != pass_default {
                continue;
            }
            let label = bot_display_name((*bot).clone(), false);
            let profile = bot.profile.name.clone();
            bot_labels.insert(profile.to_ascii_lowercase(), label.clone());
            let canonical_session_id = bot
                .profile
                .canonical_session
                .as_ref()
                .map(|s| s.resolved_id.clone().unwrap_or_else(|| s.id.clone()));
            let last_active_at = bot
                .profile
                .last_session
                .as_ref()
                .or(bot.profile.canonical_session.as_ref())
                .and_then(|s| s.last_active)
                .filter(|t| *t > 0.0)
                .map(|t| t as u64);
            ordered_bots.push(ShareBotDestination {
                profile,
                label,
                is_default: bot.is_default(),
                canonical_session_id,
                last_active_at,
            });
        }
    }

    // Build recent chats: exclude archived and cron runs, sort newest first.
    let mut recent: Vec<ShareChatDestination> = sessions
        .into_iter()
        .filter(|s| !s.archived && !is_cron_session(s.clone()) && !s.session_id.trim().is_empty())
        .map(|s| {
            let profile = if s.profile.trim().is_empty() {
                "default".to_owned()
            } else {
                s.profile.trim().to_owned()
            };
            let bot_label = bot_labels
                .get(&profile.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| {
                    if profile.eq_ignore_ascii_case("default") {
                        "Hermes".to_owned()
                    } else {
                        profile.clone()
                    }
                });
            let title = s
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .or_else(|| s.chat_name.as_deref().map(str::trim).filter(|t| !t.is_empty()))
                .unwrap_or("Untitled chat")
                .to_owned();
            let updated_at = s.updated_at.or(s.started_at);
            let (project_id, project_name) = session_project
                .get(&s.session_id)
                .map(|(pid, pname)| (Some(pid.clone()), Some(pname.clone())))
                .unwrap_or((None, None));
            ShareChatDestination {
                session_id: s.session_id,
                profile,
                title,
                bot_label,
                updated_at,
                running: s.running,
                project_id,
                project_name,
                project_matched: false,
            }
        })
        .collect();

    recent.sort_by(|a, b| {
        b.updated_at
            .unwrap_or(0)
            .cmp(&a.updated_at.unwrap_or(0))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });

    let normalized_query = normalize_search_text(query.trim());
    let is_search = !normalized_query.is_empty();

    if is_search {
        ordered_bots.retain(|b| {
            normalize_search_text(&b.label).contains(&normalized_query)
                || normalize_search_text(&b.profile).contains(&normalized_query)
        });
        project_rows.retain(|p| normalize_search_text(&p.name).contains(&normalized_query));
        recent.retain_mut(|c| {
            let proj_hit = c
                .project_name
                .as_deref()
                .is_some_and(|n| normalize_search_text(n).contains(&normalized_query));
            c.project_matched = proj_hit;
            proj_hit
                || normalize_search_text(&c.title).contains(&normalized_query)
                || normalize_search_text(&c.bot_label).contains(&normalized_query)
                || normalize_search_text(&c.profile).contains(&normalized_query)
        });
    }

    let total_recent_count = recent.len() as u32;
    recent.truncate(cap);

    let total_project_count = project_rows.len() as u32;
    let has_more_projects = if is_search {
        false
    } else if project_rows.len() > project_cap {
        project_rows.truncate(project_cap);
        true
    } else {
        false
    };

    ShareDestinationList {
        recent,
        total_recent_count,
        bots: ordered_bots,
        is_search,
        projects: project_rows,
        total_project_count,
        has_more_projects,
    }
}

/// Full list of active projects for the "All projects" view, sorted by last activity descending
/// and optionally filtered by `query`.
#[uniffi::export]
pub fn share_all_projects(
    projects: Vec<ProjectNode>,
    query: String,
) -> Vec<ShareProjectDestination> {
    let normalized_query = normalize_search_text(query.trim());
    let mut rows: Vec<ShareProjectDestination> = projects
        .into_iter()
        .filter(|p| !p.is_no_project && !p.id.trim().is_empty() && !p.label.trim().is_empty())
        .map(|p| {
            let count = p.session_count;
            ShareProjectDestination {
                project_id: p.id.trim().to_owned(),
                name: p.label.trim().to_owned(),
                path: p.path.filter(|s| !s.trim().is_empty()),
                chat_count: count,
                last_active: p.last_active,
                count_label: share_project_chat_count_label(count),
            }
        })
        .collect();
    if !normalized_query.is_empty() {
        rows.retain(|p| normalize_search_text(&p.name).contains(&normalized_query));
    }
    rows.sort_by(|a, b| {
        b.last_active
            .unwrap_or(0)
            .cmp(&a.last_active.unwrap_or(0))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.project_id.cmp(&b.project_id))
    });
    rows
}

/// Chats inside one pushed project page (P1), newest first, optionally filtered by `query`.
#[uniffi::export]
pub fn share_project_chats(
    project: ProjectNode,
    sessions: Vec<SessionSummary>,
    bots: Vec<RosterBot>,
    query: String,
) -> Vec<ShareChatDestination> {
    let member_ids: HashSet<String> = project.session_ids.iter().cloned().collect();
    let project_id = project.id.trim().to_owned();
    let project_name = project.label.trim().to_owned();
    let mut bot_labels: HashMap<String, String> = HashMap::new();
    for bot in &bots {
        let label = bot_display_name(bot.clone(), false);
        bot_labels.insert(bot.profile.name.to_ascii_lowercase(), label);
    }

    let mut rows: Vec<ShareChatDestination> = sessions
        .into_iter()
        .filter(|s| {
            !s.archived
                && !is_cron_session(s.clone())
                && !s.session_id.trim().is_empty()
                && member_ids.contains(&s.session_id)
        })
        .map(|s| {
            let profile = if s.profile.trim().is_empty() {
                "default".to_owned()
            } else {
                s.profile.trim().to_owned()
            };
            let bot_label = bot_labels
                .get(&profile.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| {
                    if profile.eq_ignore_ascii_case("default") {
                        "Hermes".to_owned()
                    } else {
                        profile.clone()
                    }
                });
            let title = s
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .or_else(|| s.chat_name.as_deref().map(str::trim).filter(|t| !t.is_empty()))
                .unwrap_or("Untitled chat")
                .to_owned();
            let updated_at = s.updated_at.or(s.started_at);
            ShareChatDestination {
                session_id: s.session_id,
                profile,
                title,
                bot_label,
                updated_at,
                running: s.running,
                project_id: Some(project_id.clone()),
                project_name: Some(project_name.clone()),
                project_matched: false,
            }
        })
        .collect();

    let normalized_query = normalize_search_text(query.trim());
    if !normalized_query.is_empty() {
        rows.retain(|c| {
            normalize_search_text(&c.title).contains(&normalized_query)
                || normalize_search_text(&c.bot_label).contains(&normalized_query)
                || normalize_search_text(&c.profile).contains(&normalized_query)
        });
    }

    rows.sort_by(|a, b| {
        b.updated_at
            .unwrap_or(0)
            .cmp(&a.updated_at.unwrap_or(0))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    rows
}

/// Tag copy for a Recent chat row belonging to a project (project name only).
#[uniffi::export]
pub fn share_project_tag_text(project_name: Option<String>) -> Option<String> {
    project_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Chat count label for a project row ("1 chat" / "N chats").
#[uniffi::export]
pub fn share_project_chat_count_label(count: u32) -> String {
    if count == 1 {
        "1 chat".to_owned()
    } else {
        format!("{count} chats")
    }
}

/// Classify raw shared items, enforce `max_bytes` (defaults to `MAX_ATTACHMENT_BYTES` when 0),
/// deduplicate and join text/links, and produce preview summary copy.
#[uniffi::export]
pub fn prepare_share_payload(items: Vec<RawShareItem>, max_bytes: u64) -> SharePayload {
    let limit = if max_bytes == 0 {
        MAX_ATTACHMENT_BYTES as u64
    } else {
        max_bytes
    };

    let mut preview_items: Vec<SharePreviewItem> = Vec::new();
    let mut attachments: Vec<ShareAttachment> = Vec::new();
    // Keep track of text entries and link entries for deduplication.
    let mut text_entries: Vec<TextEntry> = Vec::new();
    let mut rejected_names: Vec<(String, u64)> = Vec::new();

    for item in items {
        let filename = item
            .filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let url_raw = item
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let text_raw = item
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let title_raw = item
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let is_file = filename.is_some() || item.size_bytes.is_some();
        if is_file {
            let name = filename.unwrap_or_else(|| "Attachment".to_owned());
            let size = item.size_bytes.unwrap_or(0);
            let mime = resolve_file_mime(item.mime_type.as_deref(), &name);
            let kind = classify_file_kind(&mime, &name);
            let too_large = size > limit;
            let size_label = format_share_bytes(size);

            if too_large {
                rejected_names.push((name.clone(), size));
                preview_items.push(SharePreviewItem {
                    id: item.id,
                    kind,
                    display_name: name,
                    subtitle: SHARE_TOO_LARGE_REASON.to_owned(),
                    mime_type: mime,
                    size_bytes: Some(size),
                    too_large: true,
                    rejected_reason: Some(SHARE_TOO_LARGE_REASON.to_owned()),
                    url_host: None,
                });
            } else {
                let kind_label = match kind {
                    ShareItemKind::Image => "Photo",
                    ShareItemKind::Document if is_pdf(&mime, &name) => "PDF",
                    ShareItemKind::Document => "Document",
                    ShareItemKind::OtherFile => "File",
                    ShareItemKind::Text => "Text",
                    ShareItemKind::Link => "Link",
                };
                preview_items.push(SharePreviewItem {
                    id: item.id.clone(),
                    kind,
                    display_name: name.clone(),
                    subtitle: format!("{kind_label} · {size_label}"),
                    mime_type: mime.clone(),
                    size_bytes: Some(size),
                    too_large: false,
                    rejected_reason: None,
                    url_host: None,
                });
                attachments.push(ShareAttachment {
                    id: item.id,
                    kind,
                    filename: name,
                    mime_type: mime,
                    size_bytes: size,
                });
            }
            continue;
        }

        // Not a file: check link vs plain text.
        if let Some(url) = url_raw {
            let title = title_raw
                .filter(|t| t != &url)
                .or_else(|| text_raw.filter(|t| t != &url));
            let host = extract_url_host(&url);
            let display_name = title
                .clone()
                .or_else(|| host.clone())
                .unwrap_or_else(|| url.clone());
            let subtitle = match &host {
                Some(h) => format!("{h} · Link"),
                None => "Link".to_owned(),
            };
            if push_link_entry(&mut text_entries, title.clone(), url.clone()) {
                preview_items.push(SharePreviewItem {
                    id: item.id,
                    kind: ShareItemKind::Link,
                    display_name,
                    subtitle,
                    mime_type: "text/uri-list".to_owned(),
                    size_bytes: None,
                    too_large: false,
                    rejected_reason: None,
                    url_host: host,
                });
            } else if let Some(t) = title {
                if let Some(existing) = preview_items
                    .iter_mut()
                    .find(|p| p.kind == ShareItemKind::Link && (p.display_name == url || p.url_host == host))
                {
                    existing.display_name = t;
                }
            }
            continue;
        }

        if let Some(text) = text_raw {
            if is_single_http_url(&text) {
                let title = title_raw.filter(|t| t != &text);
                let host = extract_url_host(&text);
                let display_name = title
                    .clone()
                    .or_else(|| host.clone())
                    .unwrap_or_else(|| text.clone());
                let subtitle = match &host {
                    Some(h) => format!("{h} · Link"),
                    None => "Link".to_owned(),
                };
                if push_link_entry(&mut text_entries, title.clone(), text.clone()) {
                    preview_items.push(SharePreviewItem {
                        id: item.id,
                        kind: ShareItemKind::Link,
                        display_name,
                        subtitle,
                        mime_type: "text/uri-list".to_owned(),
                        size_bytes: None,
                        too_large: false,
                        rejected_reason: None,
                        url_host: host,
                    });
                } else if let Some(t) = title {
                    if let Some(existing) = preview_items
                        .iter_mut()
                        .find(|p| p.kind == ShareItemKind::Link && (p.display_name == text || p.url_host == host))
                    {
                        existing.display_name = t;
                    }
                }
            } else {
                let snippet = single_line_snippet(&text, 80);
                if push_text_entry(&mut text_entries, text) {
                    preview_items.push(SharePreviewItem {
                        id: item.id,
                        kind: ShareItemKind::Text,
                        display_name: snippet,
                        subtitle: "Text".to_owned(),
                        mime_type: "text/plain".to_owned(),
                        size_bytes: None,
                        too_large: false,
                        rejected_reason: None,
                        url_host: None,
                    });
                }
            }
        } else if let Some(title) = title_raw {
            let snippet = single_line_snippet(&title, 80);
            if push_text_entry(&mut text_entries, title) {
                preview_items.push(SharePreviewItem {
                    id: item.id,
                    kind: ShareItemKind::Text,
                    display_name: snippet,
                    subtitle: "Text".to_owned(),
                    mime_type: "text/plain".to_owned(),
                    size_bytes: None,
                    too_large: false,
                    rejected_reason: None,
                    url_host: None,
                });
            }
        }
    }

    let composer_text = join_deduplicated_text(text_entries);
    let rejected_count = rejected_names.len() as u32;
    let has_sendable_content = !attachments.is_empty() || !composer_text.is_empty();

    let (summary_title, summary_subtitle) = build_summary(&preview_items, &attachments, &composer_text);
    let error_banner = build_error_banner(
        preview_items.len(),
        &rejected_names,
        limit,
        has_sendable_content,
    );

    SharePayload {
        preview_items,
        attachments,
        composer_text,
        summary_title,
        summary_subtitle,
        error_banner,
        rejected_count,
        has_sendable_content,
    }
}

/// Case- and accent-insensitive normalization for search matching (`cré` matches `crédito`).
#[uniffi::export]
pub fn share_normalize_search_text(input: String) -> String {
    normalize_search_text(&input)
}

/// Format a byte count for share preview labels (e.g. "412 KB", "3.1 MB", "148 MB").
#[uniffi::export]
pub fn share_format_bytes(bytes: u64) -> String {
    format_share_bytes(bytes)
}

/// Canonical quiet notice shown in the chat after landing shared content.
#[uniffi::export]
pub fn share_landed_notice() -> String {
    SHARE_LANDED_NOTICE.to_owned()
}

// MARK: - Internal helpers

#[derive(Debug, Clone)]
enum TextEntry {
    Link { title: Option<String>, url: String },
    Plain(String),
}

fn push_link_entry(entries: &mut Vec<TextEntry>, title: Option<String>, url: String) -> bool {
    // If the same URL was already seen without a title and now arrives with a title, upgrade it.
    for existing in entries.iter_mut() {
        if let TextEntry::Link {
            title: existing_title,
            url: existing_url,
        } = existing
        {
            if existing_url == &url {
                if existing_title.is_none() && title.is_some() {
                    *existing_title = title;
                }
                return false;
            }
        }
    }
    entries.push(TextEntry::Link { title, url });
    true
}

fn push_text_entry(entries: &mut Vec<TextEntry>, text: String) -> bool {
    if entries.iter().any(|e| match e {
        TextEntry::Plain(s) => s == &text,
        TextEntry::Link { url, .. } => url == &text,
    }) {
        return false;
    }
    entries.push(TextEntry::Plain(text));
    true
}

fn join_deduplicated_text(entries: Vec<TextEntry>) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut parts: Vec<String> = Vec::new();
    for entry in entries {
        let formatted = match entry {
            TextEntry::Link {
                title: Some(t),
                url,
            } => format!("{t}\n{url}"),
            TextEntry::Link { title: None, url } => url,
            TextEntry::Plain(s) => s,
        };
        if seen.insert(formatted.clone()) {
            parts.push(formatted);
        }
    }
    parts.join("\n\n")
}

fn resolve_file_mime(mime: Option<&str>, filename: &str) -> String {
    if let Some(m) = mime.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = m.to_ascii_lowercase();
        if lower != "application/octet-stream" && lower != "*/*" {
            return lower;
        }
    }
    attachment_mime(filename).to_owned()
}

fn is_pdf(mime: &str, filename: &str) -> bool {
    mime == "application/pdf"
        || filename
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
}

fn classify_file_kind(mime: &str, filename: &str) -> ShareItemKind {
    if mime.starts_with("image/") {
        return ShareItemKind::Image;
    }
    if is_pdf(mime, filename)
        || mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/rtf"
                | "application/msword"
                | "application/vnd.ms-excel"
                | "application/vnd.ms-powerpoint"
        )
        || mime.starts_with("application/vnd.openxmlformats-officedocument.")
        || mime.starts_with("application/vnd.oasis.opendocument.")
    {
        return ShareItemKind::Document;
    }
    let ext = filename
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "bmp" | "tiff" | "tif" | "avif") => {
            ShareItemKind::Image
        }
        Some(
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "rtf" | "txt" | "md" | "markdown" | "csv" | "json" | "xml" | "yaml" | "yml"
            | "toml" | "html" | "htm" | "pages" | "numbers" | "key",
        ) => ShareItemKind::Document,
        _ => ShareItemKind::OtherFile,
    }
}

fn is_single_http_url(text: &str) -> bool {
    if text.chars().any(char::is_whitespace) {
        return false;
    }
    Url::parse(text)
        .ok()
        .is_some_and(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
}

fn extract_url_host(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?;
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
}

fn single_line_snippet(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

fn format_share_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.0} KB", b / KB)
    } else if b < GB {
        let mb = b / MB;
        if mb >= 100.0 || (mb - mb.round()).abs() < 0.05 {
            format!("{:.0} MB", mb)
        } else {
            format!("{:.1} MB", mb)
        }
    } else {
        format!("{:.1} GB", b / GB)
    }
}

fn build_summary(
    preview_items: &[SharePreviewItem],
    attachments: &[ShareAttachment],
    composer_text: &str,
) -> (String, String) {
    let accepted: Vec<&SharePreviewItem> = preview_items.iter().filter(|i| !i.too_large).collect();
    let rejected_count = preview_items.len() - accepted.len();

    if accepted.is_empty() {
        if rejected_count == 1 {
            return ("1 item too large".to_owned(), SHARE_TOO_LARGE_REASON.to_owned());
        } else if rejected_count > 1 {
            return (
                format!("{rejected_count} items too large"),
                SHARE_TOO_LARGE_REASON.to_owned(),
            );
        }
        return ("Nothing to share".to_owned(), String::new());
    }

    let mut photos = 0usize;
    let mut pdfs = 0usize;
    let mut docs = 0usize;
    let mut other_files = 0usize;
    let mut links = 0usize;
    let mut texts = 0usize;

    for item in &accepted {
        match item.kind {
            ShareItemKind::Image => photos += 1,
            ShareItemKind::Document => {
                if is_pdf(&item.mime_type, &item.display_name) {
                    pdfs += 1;
                } else {
                    docs += 1;
                }
            }
            ShareItemKind::OtherFile => other_files += 1,
            ShareItemKind::Link => links += 1,
            ShareItemKind::Text => texts += 1,
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if photos > 0 {
        parts.push(plural(photos, "photo", "photos"));
    }
    if pdfs > 0 {
        parts.push(plural(pdfs, "PDF", "PDFs"));
    }
    if docs > 0 {
        parts.push(plural(docs, "document", "documents"));
    }
    if other_files > 0 {
        parts.push(plural(other_files, "file", "files"));
    }
    if links > 0 {
        if links == 1 && parts.is_empty() && texts == 0 {
            parts.push("Link".to_owned());
        } else {
            parts.push(plural(links, "link", "links"));
        }
    }
    if texts > 0 && parts.is_empty() {
        parts.push("Text".to_owned());
    }

    let summary_title = if parts.is_empty() {
        if !composer_text.is_empty() {
            "Text".to_owned()
        } else {
            "Nothing to share".to_owned()
        }
    } else {
        parts.join(" + ")
    };

    let summary_subtitle = if accepted.len() == 1 {
        accepted[0].subtitle.clone()
    } else {
        let total_bytes: u64 = attachments.iter().map(|a| a.size_bytes).sum();
        let count_label = plural(accepted.len(), "item", "items");
        if total_bytes > 0 {
            format!("{count_label} · {}", format_share_bytes(total_bytes))
        } else {
            count_label
        }
    };

    (summary_title, summary_subtitle)
}

fn build_error_banner(
    total_count: usize,
    rejected: &[(String, u64)],
    limit: u64,
    has_sendable: bool,
) -> Option<String> {
    if rejected.is_empty() {
        return None;
    }
    let limit_str = format_share_bytes(limit);
    if rejected.len() == 1 {
        let (name, size) = &rejected[0];
        let size_str = format_share_bytes(*size);
        if has_sendable {
            Some(format!(
                "1 of {total_count} items can't be added: {name} is {size_str} (limit {limit_str}). The rest is added as usual."
            ))
        } else {
            Some(format!(
                "{name} is {size_str} (limit {limit_str}) and can't be added."
            ))
        }
    } else if has_sendable {
        Some(format!(
            "{} of {total_count} items exceed the {limit_str} limit and won't be added. The rest is added as usual.",
            rejected.len()
        ))
    } else {
        Some(format!(
            "{} items exceed the {limit_str} limit and can't be added.",
            rejected.len()
        ))
    }
}

fn plural(n: usize, singular: &str, plural_word: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural_word}")
    }
}

fn normalize_search_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.to_lowercase().chars() {
        if is_combining_mark(ch) {
            continue;
        }
        match fold_latin_char(ch) {
            Folded::Str(s) => out.push_str(s),
            Folded::Char(c) => out.push(c),
        }
    }
    out
}

fn is_combining_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

enum Folded {
    Char(char),
    Str(&'static str),
}

fn fold_latin_char(ch: char) -> Folded {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => Folded::Char('a'),
        'æ' => Folded::Str("ae"),
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => Folded::Char('c'),
        'ď' | 'đ' | 'ð' => Folded::Char('d'),
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => Folded::Char('e'),
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => Folded::Char('g'),
        'ĥ' | 'ħ' => Folded::Char('h'),
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => Folded::Char('i'),
        'ĵ' => Folded::Char('j'),
        'ķ' => Folded::Char('k'),
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => Folded::Char('l'),
        'ñ' | 'ń' | 'ņ' | 'ň' => Folded::Char('n'),
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => Folded::Char('o'),
        'œ' => Folded::Str("oe"),
        'ŕ' | 'ŗ' | 'ř' => Folded::Char('r'),
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => Folded::Char('s'),
        'ß' => Folded::Str("ss"),
        'ţ' | 'ť' | 'ŧ' | 'ț' => Folded::Char('t'),
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => Folded::Char('u'),
        'ŵ' => Folded::Char('w'),
        'ý' | 'ÿ' | 'ŷ' => Folded::Char('y'),
        'ź' | 'ż' | 'ž' => Folded::Char('z'),
        other => Folded::Char(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::BotMeta;
    use crate::models::ProfileSummary;

    fn make_bot(name: &str, title: Option<&str>, hidden: bool) -> RosterBot {
        RosterBot {
            gateway_id: "gw-1".into(),
            gateway_name: "casa".into(),
            profile: ProfileSummary {
                name: name.into(),
                display_name: None,
                is_default: name == "default",
                model: None,
                provider: None,
                description: None,
                path: None,
                has_avatar: false,
                previous_names: vec![],
                canonical_session: None,
                last_session: None,
                bot_meta: Some(BotMeta {
                    title: title.map(str::to_owned),
                    hidden,
                    ..Default::default()
                }),
                bot_meta_revision: None,
                ui_meta_json: None,
            },
            hermes_handle_taken: false,
            reachable: true,
        }
    }

    fn make_session(
        id: &str,
        profile: &str,
        title: Option<&str>,
        updated_at: Option<u64>,
        archived: bool,
        source: Option<&str>,
    ) -> SessionSummary {
        SessionSummary {
            session_id: id.into(),
            profile: profile.into(),
            title: title.map(str::to_owned),
            updated_at,
            started_at: updated_at,
            message_count: 2,
            running: false,
            preview: None,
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
            archived,
            ended: false,
        }
    }

    #[test]
    fn destinations_orders_recent_newest_first_excludes_archived_and_cron_and_puts_hermes_first() {
        let bots = vec![
            make_bot("ops", Some("ops"), false),
            make_bot("default", None, false),
            make_bot("secret", Some("secret"), true),
            make_bot("research", Some("research"), false),
        ];
        let sessions = vec![
            make_session("s1", "default", Some("Older chat"), Some(100), false, None),
            make_session("s2", "ops", Some("Newest chat"), Some(300), false, None),
            make_session("s3", "default", Some("Archived chat"), Some(500), true, None),
            make_session("s4", "ops", Some("Cron run"), Some(600), false, Some("cron")),
            make_session("s5", "research", Some("Middle chat"), Some(200), false, None),
        ];

        let list = share_destinations(sessions, bots, String::new(), 30);
        assert!(!list.is_search);
        assert_eq!(list.total_recent_count, 3);
        let ids: Vec<&str> = list.recent.iter().map(|c| c.session_id.as_str()).collect();
        assert_eq!(ids, vec!["s2", "s5", "s1"]);
        assert_eq!(list.recent[0].bot_label, "ops");
        assert_eq!(list.recent[2].bot_label, "Hermes");

        let bot_profiles: Vec<&str> = list.bots.iter().map(|b| b.profile.as_str()).collect();
        assert_eq!(bot_profiles, vec!["default", "ops", "research"]);
        assert_eq!(list.bots[0].label, "Hermes");
    }

    #[test]
    fn destinations_caps_recent_at_limit() {
        let bots = vec![make_bot("default", None, false)];
        let sessions: Vec<SessionSummary> = (0..45)
            .map(|i| {
                make_session(
                    &format!("s{i}"),
                    "default",
                    Some(&format!("Chat {i}")),
                    Some(i as u64),
                    false,
                    None,
                )
            })
            .collect();

        let list = share_destinations(sessions, bots, String::new(), 0);
        assert_eq!(list.total_recent_count, 45);
        assert_eq!(list.recent.len(), SHARE_MAX_RECENT as usize);
        assert_eq!(list.recent[0].session_id, "s44");
    }

    #[test]
    fn destinations_search_is_case_and_accent_insensitive() {
        let bots = vec![
            make_bot("default", None, false),
            make_bot("research", Some("research"), false),
        ];
        let sessions = vec![
            make_session("cred", "default", Some("Renegociar crédito habitação"), Some(100), false, None),
            make_session("aio", "research", Some("AIO citations"), Some(90), false, None),
            make_session("res", "default", Some("Reserva restaurante"), Some(80), false, None),
        ];

        let cred_hit = share_destinations(sessions.clone(), bots.clone(), "cré".into(), 30);
        assert!(cred_hit.is_search);
        assert_eq!(cred_hit.recent.len(), 1);
        assert_eq!(cred_hit.recent[0].session_id, "cred");
        assert!(cred_hit.bots.is_empty());

        let cre_plain = share_destinations(sessions.clone(), bots.clone(), "CRE".into(), 30);
        assert_eq!(cre_plain.recent.len(), 1);
        assert_eq!(cre_plain.recent[0].session_id, "cred");

        let nfd_hit = share_destinations(sessions.clone(), bots.clone(), "cre\u{0301}".into(), 30);
        assert_eq!(nfd_hit.recent.len(), 1);
        assert_eq!(nfd_hit.recent[0].session_id, "cred");

        // "res" matches bot `research`, chat owned by `research`, and "Reserva restaurante"
        let res_hit = share_destinations(sessions, bots, "res".into(), 30);
        assert_eq!(res_hit.bots.len(), 1);
        assert_eq!(res_hit.bots[0].profile, "research");
        let ids: Vec<&str> = res_hit.recent.iter().map(|c| c.session_id.as_str()).collect();
        assert_eq!(ids, vec!["aio", "res"]);
    }

    #[test]
    fn payload_classifies_single_photo_and_mixed_files() {
        let single = prepare_share_payload(
            vec![RawShareItem {
                id: "1".into(),
                filename: Some("IMG_4218.jpg".into()),
                mime_type: Some("image/jpeg".into()),
                size_bytes: Some(3_250_585),
                text: None,
                url: None,
                title: None,
            }],
            0,
        );
        assert_eq!(single.summary_title, "1 photo");
        assert!(single.has_sendable_content);
        assert_eq!(single.attachments.len(), 1);
        assert_eq!(single.attachments[0].kind, ShareItemKind::Image);
        assert!(single.error_banner.is_none());

        let mixed = prepare_share_payload(
            vec![
                RawShareItem {
                    id: "a".into(),
                    filename: Some("IMG_4301.jpg".into()),
                    mime_type: None,
                    size_bytes: Some(2_936_012),
                    text: None,
                    url: None,
                    title: None,
                },
                RawShareItem {
                    id: "b".into(),
                    filename: Some("IMG_4302.jpg".into()),
                    mime_type: None,
                    size_bytes: Some(2_726_297),
                    text: None,
                    url: None,
                    title: None,
                },
                RawShareItem {
                    id: "c".into(),
                    filename: Some("IMG_4303.jpg".into()),
                    mime_type: None,
                    size_bytes: Some(3_040_870),
                    text: None,
                    url: None,
                    title: None,
                },
                RawShareItem {
                    id: "d".into(),
                    filename: Some("Simulacao_banco.pdf".into()),
                    mime_type: Some("application/pdf".into()),
                    size_bytes: Some(421_888),
                    text: None,
                    url: None,
                    title: None,
                },
            ],
            0,
        );
        assert_eq!(mixed.summary_title, "3 photos + 1 PDF");
        assert!(mixed.summary_subtitle.starts_with("4 items · "));
        assert_eq!(mixed.attachments.len(), 4);
    }

    #[test]
    fn payload_handles_links_titles_and_deduplication() {
        let payload = prepare_share_payload(
            vec![
                RawShareItem {
                    id: "u1".into(),
                    filename: None,
                    mime_type: None,
                    size_bytes: None,
                    text: Some("https://www.publico.pt/economia/euribor".into()),
                    url: None,
                    title: Some("Euribor desce pelo terceiro mês".into()),
                },
                RawShareItem {
                    id: "u2".into(),
                    filename: None,
                    mime_type: None,
                    size_bytes: None,
                    text: None,
                    url: Some("https://www.publico.pt/economia/euribor".into()),
                    title: None,
                },
            ],
            0,
        );
        assert_eq!(payload.summary_title, "Link");
        assert_eq!(payload.preview_items.len(), 1);
        assert_eq!(
            payload.composer_text,
            "Euribor desce pelo terceiro mês\nhttps://www.publico.pt/economia/euribor"
        );
        assert_eq!(payload.preview_items[0].url_host.as_deref(), Some("publico.pt"));
    }

    #[test]
    fn payload_flags_oversized_files_and_keeps_valid_ones() {
        let partial = prepare_share_payload(
            vec![
                RawShareItem {
                    id: "ok".into(),
                    filename: Some("Orcamento_buffet.pdf".into()),
                    mime_type: Some("application/pdf".into()),
                    size_bytes: Some(217_088),
                    text: None,
                    url: None,
                    title: None,
                },
                RawShareItem {
                    id: "big".into(),
                    filename: Some("Gravacao_catalogue.mov".into()),
                    mime_type: Some("video/quicktime".into()),
                    size_bytes: Some(148 * 1024 * 1024),
                    text: None,
                    url: None,
                    title: None,
                },
            ],
            0,
        );
        assert!(partial.has_sendable_content);
        assert_eq!(partial.rejected_count, 1);
        assert_eq!(partial.attachments.len(), 1);
        assert_eq!(partial.attachments[0].id, "ok");
        assert!(partial.preview_items[1].too_large);
        assert_eq!(
            partial.preview_items[1].rejected_reason.as_deref(),
            Some(SHARE_TOO_LARGE_REASON)
        );
        assert!(partial.error_banner.is_some());

        let all_big = prepare_share_payload(
            vec![RawShareItem {
                id: "big".into(),
                filename: Some("Gravacao_catalogue.mov".into()),
                mime_type: Some("video/quicktime".into()),
                size_bytes: Some(148 * 1024 * 1024),
                text: None,
                url: None,
                title: None,
            }],
            0,
        );
        assert!(!all_big.has_sendable_content);
        assert_eq!(all_big.summary_title, "1 item too large");
        assert!(all_big.attachments.is_empty());
        assert!(all_big.error_banner.is_some());
    }

    fn make_project(id: &str, label: &str, session_ids: &[&str], last_active: Option<u64>, is_no_project: bool) -> ProjectNode {
        ProjectNode {
            id: id.into(),
            label: label.into(),
            path: Some(format!("/srv/{id}")),
            color: None,
            icon: None,
            is_auto: false,
            is_no_project,
            session_count: session_ids.len() as u32,
            last_active,
            session_ids: session_ids.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn share_projects_caps_at_three_excludes_no_project_and_tags_recent() {
        let projects = vec![
            make_project("p1", "Nimbus", &["s1", "s2"], Some(500), false),
            make_project("p2", "hermes-native", &["s3"], Some(400), false),
            make_project("p3", "Catalogue", &["s4"], Some(300), false),
            make_project("p4", "Weatherly", &[], Some(200), false),
            make_project("none", "No project", &["s5"], Some(600), true),
        ];
        let sessions = vec![
            make_session("s1", "default", Some("Pricing copy"), Some(500), false, None),
            make_session("s3", "default", Some("iOS review"), Some(400), false, None),
            make_session("s5", "default", Some("Wi-Fi audit"), Some(350), false, None),
        ];
        let list = share_destinations_with_projects(sessions, vec![], projects.clone(), "".into(), 30, 0);
        assert_eq!(list.projects.len(), 3);
        assert_eq!(list.total_project_count, 4);
        assert!(list.has_more_projects);
        assert_eq!(
            list.projects.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["Nimbus", "hermes-native", "Catalogue"]
        );
        assert_eq!(list.projects[0].count_label, "2 chats");
        assert_eq!(list.projects[1].count_label, "1 chat");

        // Recent chats carry project tags when inside a project, None for No project.
        assert_eq!(share_project_tag_text(list.recent[0].project_name.clone()).as_deref(), Some("Nimbus"));
        assert_eq!(list.recent[0].project_id.as_deref(), Some("p1"));
        assert_eq!(list.recent[2].project_name, None);

        // All projects includes the 4th project and still excludes No project.
        let all = share_all_projects(projects, "".into());
        assert_eq!(all.len(), 4);
        assert_eq!(all[3].name, "Weatherly");
    }

    #[test]
    fn share_projects_search_matches_project_name_and_marks_project_context() {
        let projects = vec![
            make_project("p1", "Nimbus", &["s1"], Some(500), false),
            make_project("p2", "Catalogue", &["s2"], Some(400), false),
        ];
        let sessions = vec![
            make_session("s1", "default", Some("Q1 pricing decision"), Some(500), false, None),
            make_session("s2", "default", Some("Menu tasting"), Some(400), false, None),
        ];
        let list = share_destinations_with_projects(sessions.clone(), vec![], projects.clone(), "nim".into(), 30, 0);
        assert!(list.is_search);
        assert_eq!(list.projects.len(), 1);
        assert_eq!(list.projects[0].name, "Nimbus");
        assert_eq!(list.recent.len(), 1);
        assert_eq!(list.recent[0].session_id, "s1");
        assert!(list.recent[0].project_matched);
        assert_eq!(list.recent[0].project_name.as_deref(), Some("Nimbus"));

        // Project drill-in returns only that project's chats, newest first.
        let drill = share_project_chats(projects[0].clone(), sessions, vec![], "".into());
        assert_eq!(drill.len(), 1);
        assert_eq!(drill[0].session_id, "s1");
        assert_eq!(drill[0].project_id.as_deref(), Some("p1"));
    }
}
