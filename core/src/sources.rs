//! Where a session came from: desktop's `apps/desktop/src/lib/session-source.ts`, so every client
//! (macOS now, iOS / Android later) labels and splits sessions the same way.

/// Sources that run on the gateway host rather than on an external messaging platform
/// (`session-source.ts:51-61` `LOCAL_SESSION_SOURCE_IDS`). The messaging slice excludes them.
pub const LOCAL_SESSION_SOURCES: &[&str] = &["acp", "cli", "codex", "desktop", "gateway", "kanban", "local", "oneshot", "tui"];

/// External messaging platforms, each its own sidebar section (`session-source.ts:66-87`
/// `MESSAGING_SESSION_SOURCE_IDS`).
pub const MESSAGING_SESSION_SOURCES: &[&str] = &[
    "telegram", "discord", "slack", "mattermost", "matrix", "signal", "whatsapp", "bluebubbles", "photon",
    "homeassistant", "email", "sms", "webhook", "api_server", "weixin", "wecom", "qqbot", "yuanbao", "dingtalk",
    "feishu",
];

/// The sources the messaging slice leaves out (`use-session-list-actions.ts:79`
/// `MESSAGING_EXCLUDED_SOURCES`: cron and every local source).
pub fn messaging_excluded_sources() -> Vec<&'static str> {
    std::iter::once("cron").chain(LOCAL_SESSION_SOURCES.iter().copied()).collect()
}

/// The sources desktop's recents slice leaves out (`use-session-list-actions.ts:67-75`
/// `SIDEBAR_EXCLUDED_SOURCES`): editor, cron, worker and tool rows and every messaging platform.
pub fn recents_excluded_sources() -> Vec<&'static str> {
    ["acp", "cron", "kanban", "oneshot", "subagent", "tool"].into_iter().chain(MESSAGING_SESSION_SOURCES.iter().copied()).collect()
}

/// `normalizeSessionSource` (`session-source.ts:97`, `lib/text.ts:11`): trimmed, lower case,
/// `None` when empty.
pub fn normalize_source(source: Option<&str>) -> Option<String> {
    source.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty())
}

/// Whether `source` is an external messaging platform (`session-source.ts:91` `isMessagingSource`).
#[uniffi::export]
pub fn is_messaging_source(source: Option<String>) -> bool {
    normalize_source(source.as_deref()).is_some_and(|id| MESSAGING_SESSION_SOURCES.contains(&id.as_str()))
}

/// The label desktop shows for a source (`session-source.ts:3-29` `SOURCE_LABELS`, `:123`
/// `sessionSourceLabel`): a known platform's name, else the id with `_`/`-` as spaces and each
/// word capitalised.
#[uniffi::export]
pub fn session_source_label(source: Option<String>) -> Option<String> {
    let id = normalize_source(source.as_deref())?;
    let known = match id.as_str() {
        "acp" => "ACP",
        "api_server" => "API",
        "bluebubbles" => "iMessage",
        "cli" => "CLI",
        "codex" => "Codex",
        "desktop" => "Desktop",
        "discord" => "Discord",
        "email" => "Email",
        "gateway" => "Gateway",
        "kanban" => "Kanban",
        "local" => "Local",
        "matrix" => "Matrix",
        "mattermost" => "Mattermost",
        "oneshot" => "One-shot",
        "photon" => "Photon",
        "qqbot" => "QQ",
        "signal" => "Signal",
        "slack" => "Slack",
        "sms" => "SMS",
        "telegram" => "Telegram",
        "tui" => "TUI",
        "webhook" => "Webhook",
        "weixin" => "WeChat",
        "whatsapp" => "WhatsApp",
        "yuanbao" => "Yuanbao",
        _ => "",
    };
    if !known.is_empty() {
        return Some(known.to_owned());
    }
    // `id.replace(/[_-]+/g, ' ').replace(/\b\w/g, c => c.toUpperCase())`
    let spaced = id.split(['_', '-']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(spaced.len());
    let mut boundary = true;
    for c in spaced.chars() {
        if boundary {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        boundary = !c.is_alphanumeric();
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messaging_sources_and_labels_follow_desktop() {
        assert!(is_messaging_source(Some(" Telegram ".into())));
        assert!(is_messaging_source(Some("discord".into())) && is_messaging_source(Some("api_server".into())));
        for local in ["gui", "cli", "tui", "desktop", "cron", "acp", ""] {
            assert!(!is_messaging_source(Some(local.into())), "{local}");
        }
        assert!(!is_messaging_source(None));
        assert_eq!(session_source_label(Some("telegram".into())).as_deref(), Some("Telegram"));
        assert_eq!(session_source_label(Some("bluebubbles".into())).as_deref(), Some("iMessage"));
        assert_eq!(session_source_label(Some("weixin".into())).as_deref(), Some("WeChat"));
        assert_eq!(session_source_label(Some("home_assistant".into())).as_deref(), Some("Home Assistant"));
        assert_eq!(session_source_label(Some("dingtalk".into())).as_deref(), Some("Dingtalk"));
        assert_eq!(session_source_label(Some("  ".into())), None);
        assert_eq!(messaging_excluded_sources()[0], "cron");
        assert!(messaging_excluded_sources().contains(&"tui") && !messaging_excluded_sources().contains(&"telegram"));
    }
}
