//! Failed-turn cards. Keep the final assistant message separate and intact.
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default, Clone, PartialEq, uniffi::Record)]
pub struct ErrorSurface {
    pub layer: Option<String>,
    pub message: Option<String>,
    pub code: Option<String>,
    pub retryable: Option<bool>,
    pub resets_at: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum TurnFailureKind {
    RateLimit,
    Billing,
    Auth,
    ContextLength,
    ProviderUnavailable,
    ContentPolicy,
    Network,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum TurnFailureAction {
    SwitchModel,
    Retry,
    AddFallback,
    OpenSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct TurnFailure {
    pub kind: TurnFailureKind,
    pub title: String,
    pub body: Option<String>,
    pub resets_at: Option<i64>,
    pub retryable: bool,
    pub actions: Vec<TurnFailureAction>,
}

/// Shared cache format. An unrecognised card must not invalidate an entire transcript.
#[uniffi::export]
pub fn encode_turn_failure(card: TurnFailure) -> String {
    serde_json::to_string(&card).unwrap_or_default()
}

#[uniffi::export]
pub fn decode_turn_failure(json: String) -> Option<TurnFailure> {
    serde_json::from_str(&json).ok()
}

// limit_reset_copy rounds up to minutes. The gateway clock may be in another zone.
fn reset(text: &str, now: i64) -> Option<i64> {
    static WAIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"Limit resets at [0-2][0-9]:[0-5][0-9] \(in (?:([0-9]+)h )?([0-9]+)m\)")
            .unwrap()
    });
    let c = WAIT.captures(text)?;
    let hours: i64 = c.get(1).map_or("0", |m| m.as_str()).parse().ok()?;
    let minutes = hours.checked_mul(60)?.checked_add(c[2].parse().ok()?)?;
    now.checked_add(minutes.checked_mul(60)?)
}

fn safe_detail(text: &str) -> String {
    static OPAQUE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[\w-]{40,}").unwrap());
    OPAQUE
        .replace_all(&safe_identity(text), "<redacted>")
        .into_owned()
}

fn safe_identity(text: &str) -> String {
    static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"(?i)[a-z]+://\S+|(?:bearer|token|password|api[_ -]?key|secret)["'\s:=]+[^\s,]+|\b(?:sk-|ghp_|github_pat_|eyJ)\S+"#
    ).unwrap()
    });
    let secrets: Vec<_> = SECRET.find_iter(text).map(|m| m.as_str()).collect();
    crate::settings::vault::redact_text(text.to_owned(), &secrets)
}

#[uniffi::export]
pub fn turn_failure(
    error: Option<String>,
    error_surface: Option<ErrorSurface>,
    failure_reason: Option<String>,
    text: Option<String>,
) -> TurnFailure {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let surface = error_surface.unwrap_or_default();
    let raw = error.as_deref().unwrap_or_default().trim();
    let is_code = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let original = [
        surface.code.as_deref(),
        failure_reason.as_deref(),
        Some(raw),
    ]
    .into_iter()
    .flatten()
    .find(|s| is_code(s) && !s.eq_ignore_ascii_case("unknown"))
    .unwrap_or_default();
    let layer = surface.layer.as_deref().unwrap_or_default();
    let code = original.to_ascii_lowercase();
    let provider = surface.provider.as_deref().map(safe_identity);
    let model = surface.model.as_deref().map(safe_identity);
    let service = provider.as_deref().unwrap_or("The AI service");
    let name = model.as_deref().unwrap_or("This model");
    use TurnFailureKind::*;
    // English copy from desktop i18n/en_error_codes.ts and en_error_card.ts.
    let (kind, title) = match code.as_str() {
        "rate_limit" | "rate_limited" | "429" => (RateLimit, "Usage limit reached".into()),
        "upstream_rate_limit" => (RateLimit, format!("{name} is busy right now")),
        "free_tier_rate_limited" => (RateLimit, "Free allowance used up".into()),
        "usage_window" | "free_plan_limit" => (RateLimit, "Included usage used up".into()),
        "billing" | "credits" | "insufficient_credits" => {
            (Billing, format!("{service} is out of credits"))
        }
        "billing_unverified" => (Billing, "Couldn't verify your balance".into()),
        "auth" | "auth_permanent" | "invalid_api_key" => {
            (Auth, format!("{service} rejected your API key"))
        }
        "unauthorized" | "authentication_error" => (Auth, "Sign-in problem".into()),
        "context_length" | "context_length_exceeded" | "context_overflow" => {
            (ContextLength, "This chat is too long".into())
        }
        "payload_too_large" => (ContextLength, "This message is too large".into()),
        "provider_unavailable" | "overloaded" => {
            (ProviderUnavailable, format!("{service} is busy right now"))
        }
        "server_error" => (ProviderUnavailable, format!("{service} is having problems")),
        "free_tier_at_capacity" => (ProviderUnavailable, "Free tier is busy".into()),
        "model_not_found" => (ProviderUnavailable, format!("{name} isn't available")),
        "content_filter" | "content_policy" | "content_policy_blocked" => {
            (ContentPolicy, format!("{service} declined this message"))
        }
        "timeout" | "network" | "network_error" | "connection_error" => (
            Network,
            format!(
                "Can't reach {}",
                provider.as_deref().unwrap_or("the AI service")
            ),
        ),
        "stream_drop" | "streaming" => (Network, "The reply was cut off".into()),
        "disk_full" => (Unknown, "Your disk is full".into()),
        "no_reply" => (Network, "The reply didn't arrive".into()),
        "invalid_response" => (ProviderUnavailable, "Couldn't read the reply".into()),
        "truncated" => (Unknown, "The reply was cut short".into()),
        "free_tier_disabled" | "free_tier_refused" => (Auth, "Sign in to keep chatting".into()),
        "free_tier_model_not_free" => (Auth, "This model needs a sign-in".into()),
        "free_tier_outage" => (ProviderUnavailable, "Free model is having trouble".into()),
        "free_tier_route" => (Network, "Can't reach the free model".into()),
        "upstream_blocked" => (Network, format!("{service} blocked this request")),
        "ssl_cert_verification" => (
            Network,
            format!(
                "Can't verify {}'s connection",
                provider.as_deref().unwrap_or("the AI service")
            ),
        ),
        "provider_policy_blocked" => (
            ContentPolicy,
            format!(
                "{service} settings block {}",
                model.as_deref().unwrap_or("this model")
            ),
        ),
        "data_policy_denied" => (
            ContentPolicy,
            "This chat needs a model that doesn't train on your data".into(),
        ),
        "format_error" => (
            ProviderUnavailable,
            format!("{service} rejected this request"),
        ),
        "empty_response" => (ProviderUnavailable, "Couldn't get a reply".into()),
        "loop_error" => (Unknown, "Hermes couldn't finish this step".into()),
        "local_runtime_unavailable" => (
            ProviderUnavailable,
            "Can't reach the local model server".into(),
        ),
        "session_owner_busy" => (Unknown, "Hermes is busy in this chat".into()),
        "session_owner_unconfirmed" => (Unknown, "Your message may already be queued".into()),
        "session_not_owned" => (Unknown, "Chat open somewhere else".into()),
        "cron_session_read_only" => (Unknown, "This chat belongs to a scheduled job".into()),
        "session_read_only" => (Unknown, "This chat is read-only".into()),
        "workspace_unavailable" => (Unknown, "This chat's folder is gone".into()),
        "launch_credentials_unavailable" => (Auth, "This chat's API key changed".into()),
        "agent_init_failed" => (ProviderUnavailable, "Couldn't start this chat".into()),
        "" if layer == "billing" => (Billing, "Out of credits".into()),
        "" if layer == "auth" => (Auth, "Sign-in problem".into()),
        "" if !layer.is_empty() => (Unknown, "Something went wrong".into()),
        "interrupted" => (Unknown, "Turn interrupted".into()),
        "" | "generic" | "provider" | "unknown" => {
            (Unknown, "Hermes couldn't finish this reply".into())
        }
        _ => {
            static CAMEL: LazyLock<regex::Regex> =
                LazyLock::new(|| regex::Regex::new("([a-z0-9])([A-Z])").unwrap());
            let mut title = CAMEL
                .replace_all(&safe_detail(original), "$1 $2")
                .to_ascii_lowercase()
                .replace(['_', '-'], " ");
            if let Some(first) = title.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            (Unknown, title)
        }
    };
    let body = if let Some(message) = surface
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(safe_detail(message))
    } else if kind == RateLimit {
        let identity = [provider, model]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        (!identity.is_empty()).then_some(identity)
    } else if kind == Unknown && !raw.is_empty() && !is_code(raw) {
        Some(safe_detail(raw))
    } else if original.is_empty() && kind == Unknown {
        match layer {
            "gateway" => Some("Couldn't send your message".into()),
            "endpoint" => Some("Can't reach your model server".into()),
            "runtime" => Some("Hermes hit a problem".into()),
            "disk" => Some("Disk full".into()),
            "provider" => Some("The AI service returned an error".into()),
            _ => None,
        }
    } else {
        None
    };
    let resets_at = surface
        .resets_at
        .filter(|t| (1..=253402300799).contains(t))
        .or_else(|| reset(text.as_deref()?, now))
        .filter(|t| (1..=253402300799).contains(t));
    let retryable = surface.retryable.unwrap_or_else(|| match code.as_str() {
        "upstream_blocked" | "ssl_cert_verification" | "format_error" | "model_not_found" => false,
        "loop_error" | "session_owner_busy" => true,
        _ => matches!(kind, RateLimit | Network | ProviderUnavailable),
    });
    // The existing retry command rewinds the latest stored prompt, which may be
    // a different turn. Never advertise it on a card without a bound target.
    let mut actions = Vec::new();
    if (!matches!(kind, Unknown | ContentPolicy) && code != "launch_credentials_unavailable")
        || matches!(
            code.as_str(),
            "provider_policy_blocked" | "data_policy_denied"
        )
    {
        actions.push(TurnFailureAction::SwitchModel);
    }
    if kind == RateLimit || (kind == ProviderUnavailable && retryable) {
        actions.push(TurnFailureAction::AddFallback);
    }
    TurnFailure {
        kind,
        title,
        body,
        resets_at,
        retryable,
        actions,
    }
}

#[uniffi::export]
pub fn turn_reset_line(clock: String, resets_at: i64, now: i64) -> String {
    let minutes = resets_at.saturating_sub(now).saturating_add(59) / 60;
    if minutes <= 0 {
        return format!("Reset at {clock}");
    }
    let hours = if minutes >= 60 {
        format!("{}h ", minutes / 60)
    } else {
        String::new()
    };
    format!("Resets at {clock} · in {hours}{}m", minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TurnFailureKind::*;

    #[test]
    fn turn_failure_copy() {
        for (error, kind, title) in [
            ("rate_limit", RateLimit, "Usage limit reached"),
            (
                "upstream_rate_limit",
                RateLimit,
                "This model is busy right now",
            ),
            (
                "free_tier_rate_limited",
                RateLimit,
                "Free allowance used up",
            ),
            (
                "auth_permanent",
                Auth,
                "The AI service rejected your API key",
            ),
            ("context_length", ContextLength, "This chat is too long"),
            (
                "content_filter",
                ContentPolicy,
                "The AI service declined this message",
            ),
            ("timeout", Network, "Can't reach the AI service"),
            ("some_code", Unknown, "Some code"),
            (
                "SESSION_OWNER_UNCONFIRMED",
                Unknown,
                "Your message may already be queued",
            ),
            ("SESSION_NOT_OWNED", Unknown, "Chat open somewhere else"),
            (
                "cron_session_read_only",
                Unknown,
                "This chat belongs to a scheduled job",
            ),
            ("session_read_only", Unknown, "This chat is read-only"),
            (
                "workspace_unavailable",
                Unknown,
                "This chat's folder is gone",
            ),
            (
                "launch_credentials_unavailable",
                Auth,
                "This chat's API key changed",
            ),
            (
                "agent_init_failed",
                ProviderUnavailable,
                "Couldn't start this chat",
            ),
            ("RuntimeError", Unknown, "Runtime error"),
            (
                "upstream_blocked",
                Network,
                "The AI service blocked this request",
            ),
            (
                "ssl_cert_verification",
                Network,
                "Can't verify the AI service's connection",
            ),
            (
                "provider_policy_blocked",
                ContentPolicy,
                "The AI service settings block this model",
            ),
            (
                "data_policy_denied",
                ContentPolicy,
                "This chat needs a model that doesn't train on your data",
            ),
            (
                "format_error",
                ProviderUnavailable,
                "The AI service rejected this request",
            ),
            (
                "empty_response",
                ProviderUnavailable,
                "Couldn't get a reply",
            ),
            ("loop_error", Unknown, "Hermes couldn't finish this step"),
            (
                "local_runtime_unavailable",
                ProviderUnavailable,
                "Can't reach the local model server",
            ),
            ("SESSION_OWNER_BUSY", Unknown, "Hermes is busy in this chat"),
            (
                "Provider failed",
                Unknown,
                "Hermes couldn't finish this reply",
            ),
            ("", Unknown, "Hermes couldn't finish this reply"),
        ] {
            let f = turn_failure((!error.is_empty()).then(|| error.into()), None, None, None);
            assert_eq!((f.kind, f.title.as_str()), (kind, title));
            assert_eq!(
                f.body.as_deref(),
                (error == "Provider failed").then_some(error)
            );
        }
        let f = turn_failure(
            Some("Failed at https://example.invalid/path?token=test".into()),
            None,
            None,
            None,
        );
        assert_eq!(f.body.as_deref(), Some("Failed at <redacted>"));
    }

    #[test]
    fn turn_failure_layer_and_message() {
        for layer in ["gateway", "endpoint", "runtime", "disk"] {
            let surface = ErrorSurface {
                layer: Some(layer.into()),
                code: Some("unknown".into()),
                ..Default::default()
            };
            let f = turn_failure(None, Some(surface), None, None);
            assert_eq!(f.title, "Something went wrong");
            assert!(f.body.is_some());
        }
        let surface = ErrorSurface {
            message: Some("Check https://example.invalid/path".into()),
            ..Default::default()
        };
        assert_eq!(
            turn_failure(None, Some(surface), None, None)
                .body
                .as_deref(),
            Some("Check <redacted>")
        );
        let model = "long-model-identifier-that-is-over-forty-characters";
        let surface = ErrorSurface {
            model: Some(model.into()),
            ..Default::default()
        };
        assert_eq!(
            turn_failure(Some("rate_limit".into()), Some(surface), None, None)
                .body
                .as_deref(),
            Some(model)
        );
    }

    #[test]
    fn turn_failure_reset() {
        let line = "Provider said: Limit resets at 19:23 (in 1h 27m). This turn did not complete.";
        assert_eq!(reset(line, 10), Some(5230));
        assert_eq!(reset("Limit resets at 00:01 (in 2m).", 10), Some(130));
        assert_eq!(
            turn_reset_line("19:23".into(), 5230, 10),
            "Resets at 19:23 · in 1h 27m"
        );
        let f = turn_failure(Some("rate_limit".into()), None, None, Some(line.into()));
        assert!(f.resets_at.is_some() && f.retryable);
        assert_eq!(
            f.actions,
            [
                TurnFailureAction::SwitchModel,
                TurnFailureAction::AddFallback
            ]
        );
        assert_eq!(decode_turn_failure(encode_turn_failure(f.clone())), Some(f));
    }
}
