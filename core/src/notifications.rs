//! Platform-independent text for waiting-request notifications.
//! Delivery, replay suppression and request lifecycle belong to the platform.
use crate::kanban::{KanbanNeed, KanbanNeedKind};
use crate::models::SessionEvent;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KanbanNotificationText {
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
}

const KANBAN_BODY_MAX_CHARS: usize = 140;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PromptNotificationText {
    pub request_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub body: String,
    pub banner_title: String,
    pub banner_detail: String,
}

/// Stable request and conversation identifiers for platform notification grouping.
#[uniffi::export]
pub fn prompt_notification_identifier(
    gateway_id: String,
    session_id: String,
    request_id: String,
) -> String {
    format!("prompt::{gateway_id}::{session_id}::{request_id}")
}

#[uniffi::export]
pub fn session_notification_thread_identifier(gateway_id: String, session_id: String) -> String {
    format!("session::{gateway_id}::{session_id}")
}

/// Stable identifier for a Kanban needs-you notification (D8).
#[uniffi::export]
pub fn kanban_notification_identifier(gateway_id: String, board: String, task_id: String) -> String {
    format!("kanban::{gateway_id}::{board}::{task_id}")
}

fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    while out.ends_with(char::is_whitespace) {
        out.pop();
    }
    out.push('…');
    out
}

/// Shared copy for a Kanban needs-you notification (D8).
#[uniffi::export]
pub fn kanban_notification_text(
    need: KanbanNeed,
    gateway_name: Option<String>,
) -> KanbanNotificationText {
    let title = match need.kind {
        KanbanNeedKind::Input => "Needs your input",
        KanbanNeedKind::Review => "Waiting for your review",
    }
    .to_owned();
    let board = need.board_name.trim();
    let board = if board.is_empty() { need.board.trim() } else { board };
    let gateway = gateway_name.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let subtitle = match (Some(board).filter(|s| !s.is_empty()), gateway) {
        (Some(b), Some(g)) => Some(format!("{b} · {g}")),
        (Some(b), None) => Some(b.to_owned()),
        (None, Some(g)) => Some(g.to_owned()),
        (None, None) => None,
    };
    let task_title = single_line(&need.title);
    let task_label = if task_title.is_empty() { single_line(&need.task_id) } else { task_title };
    let reason = need.reason.as_deref().map(single_line).filter(|s| !s.is_empty());
    let raw_body = match (task_label.is_empty(), reason) {
        (false, Some(r)) => format!("{task_label} — {r}"),
        (false, None) => match need.kind {
            KanbanNeedKind::Input => format!("{task_label} — Waiting for your input."),
            KanbanNeedKind::Review => format!("{task_label} — Waiting for your review."),
        },
        (true, Some(r)) => r,
        (true, None) => match need.kind {
            KanbanNeedKind::Input => "A task is waiting for your input.".into(),
            KanbanNeedKind::Review => "A task is waiting for your review.".into(),
        },
    };
    KanbanNotificationText {
        title,
        subtitle,
        body: truncate_chars(&raw_body, KANBAN_BODY_MAX_CHARS),
    }
}

fn single_line(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Format a prompt. Replayed events are deliberately not eligible for a new alert.
///
/// Approval and sudo notifications never include command text or tool descriptions so inline
/// credentials, tokens, or scripts cannot leak to OS notification centers or lock screens; the
/// full command stays inside the app UI.
#[uniffi::export]
pub fn prompt_notification_text(
    event: SessionEvent,
    session_title: Option<String>,
    gateway_name: Option<String>,
) -> Option<PromptNotificationText> {
    let title = session_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let gateway = gateway_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let subtitle = match (title, gateway) {
        (Some(t), Some(g)) => Some(format!("{t} · {g}")),
        (Some(t), None) => Some(t.to_owned()),
        (None, Some(g)) => Some(g.to_owned()),
        _ => None,
    };
    let label = title.or(gateway).unwrap_or("Hermes");
    let (request_id, notification_title, body, banner_title, banner_detail) = match event {
        SessionEvent::ApprovalRequested { prompt: p } if !p.replayed => (
            p.prompt_id,
            "Approval Required".into(),
            format!("Approval needed in {label}"),
            format!("Approval required in “{label}”"),
            String::new(),
        ),
        SessionEvent::ClarifyRequested { prompt: p } if !p.replayed => {
            let first = p
                .questions
                .first()
                .map(|q| single_line(&q.question))
                .unwrap_or_default();
            let extra = p.questions.len().saturating_sub(1);
            let body = if first.is_empty() {
                "Hermes is waiting for your answer.".into()
            } else if extra > 0 {
                format!("{first} (+{extra} more)")
            } else {
                first.clone()
            };
            (
                p.request_id,
                "Question from Hermes".into(),
                body,
                format!("Question in “{label}”"),
                first,
            )
        }
        SessionEvent::SudoRequested { prompt: p } if !p.replayed => (
            p.request_id,
            "Administrator Password Required".into(),
            format!("Password requested by {label}"),
            format!("Password required in “{label}”"),
            String::new(),
        ),
        SessionEvent::SecretRequested { prompt: p } if !p.replayed => {
            let env = single_line(&p.env_var);
            let prompt = single_line(&p.prompt);
            let title = if env.is_empty() {
                "Secret Required".into()
            } else {
                format!("Secret Required: {env}")
            };
            let body = if prompt.is_empty() {
                "Hermes needs a secret value to continue.".into()
            } else {
                prompt.clone()
            };
            (
                p.request_id,
                title,
                body,
                format!("Secret required in “{label}”"),
                if env.is_empty() { prompt } else { env },
            )
        }
        _ => return None,
    };
    Some(PromptNotificationText {
        request_id,
        title: notification_title,
        subtitle,
        body,
        banner_title,
        banner_detail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ApprovalPrompt, ClarifyPrompt, ClarifyQuestion, SecretPrompt, SudoPrompt};
    use crate::p2p::invite::INVITE_PREFIX;
    use std::collections::HashMap;

    #[test]
    fn formats_waiting_requests_and_ignores_replay() {
        let approval = ApprovalPrompt {
            prompt_id: "a".into(),
            execution_generation: None,
            command: "rm\n build".into(),
            description: " Clean ".into(),
            choices: vec![],
            replayed: false,
        };
        let format = |event| {
            prompt_notification_text(event, Some(" Deploy ".into()), Some(" Work ".into())).unwrap()
        };
        let a = format(SessionEvent::ApprovalRequested {
            prompt: approval.clone(),
        });
        assert_eq!(a.body, "Approval needed in Deploy");
        assert_eq!(a.subtitle.as_deref(), Some("Deploy · Work"));
        assert_eq!(a.banner_title, "Approval required in “Deploy”");
        assert_eq!(a.banner_detail, "");
        let questions = vec!["Pick region", "Confirm backup"]
            .into_iter()
            .map(|q| ClarifyQuestion {
                qid: q.into(),
                question: q.into(),
                choices: vec![],
                multi_select: false,
            })
            .collect();
        let c = format(SessionEvent::ClarifyRequested {
            prompt: ClarifyPrompt {
                request_id: "c".into(),
                questions,
                batch: false,
                answers: HashMap::new(),
                replayed: false,
            },
        });
        assert_eq!(c.body, "Pick region (+1 more)");
        let s = format(SessionEvent::SudoRequested {
            prompt: SudoPrompt {
                request_id: "s".into(),
                command: "apt update".into(),
                replayed: false,
            },
        });
        assert_eq!(s.body, "Password requested by Deploy");
        assert_eq!(s.banner_title, "Password required in “Deploy”");
        assert_eq!(s.banner_detail, "");
        let secret = format(SessionEvent::SecretRequested {
            prompt: SecretPrompt {
                request_id: "x".into(),
                env_var: "KEY".into(),
                prompt: "Enter key".into(),
                replayed: false,
            },
        });
        assert_eq!(secret.title, "Secret Required: KEY");
        assert_eq!(secret.body, "Enter key");
        assert!(prompt_notification_text(
            SessionEvent::ApprovalRequested {
                prompt: ApprovalPrompt {
                    replayed: true,
                    ..approval
                }
            },
            None,
            None
        )
        .is_none());
    }

    #[test]
    fn approval_and_sudo_notifications_never_include_command_text_or_secrets() {
        let invite_cmd = format!("INVITE={INVITE_PREFIX}INVITESECRET9876543210");
        let cases: &[(&str, &str)] = &[
            ("run --password 'one SECONDSECRET'", "SECONDSECRET"),
            (
                r#"curl -d '{"password":"JSONSECRET"}' https://x.test"#,
                "JSONSECRET",
            ),
            ("curl -u alice:AUTHSECRET https://x.test", "AUTHSECRET"),
            (
                "curl -H 'Authorization:Bearer BEARERSECRET' https://x.test",
                "BEARERSECRET",
            ),
            (
                "curl -H 'X-API-Key: APIKEYSECRET' https://x.test",
                "APIKEYSECRET",
            ),
            (
                "curl 'https://host/v1?a=1&token=QUERYSECRET'",
                "QUERYSECRET",
            ),
            (&invite_cmd, "INVITESECRET9876543210"),
            (&invite_cmd, INVITE_PREFIX),
            (
                "OPENAI_API_KEY=sk-secret123456 curl https://alice:hunter2@api.example.com/v1/deploy",
                "sk-secret123456",
            ),
            (
                "OPENAI_API_KEY=sk-secret123456 curl https://alice:hunter2@api.example.com/v1/deploy",
                "hunter2",
            ),
        ];

        for &(command, secret) in cases {
            let approval = prompt_notification_text(
                SessionEvent::ApprovalRequested {
                    prompt: ApprovalPrompt {
                        prompt_id: "apr".into(),
                        execution_generation: None,
                        command: command.into(),
                        description: format!("Run {command}"),
                        choices: vec![],
                        replayed: false,
                    },
                },
                Some("Ops".into()),
                Some("Prod".into()),
            )
            .unwrap();
            assert_eq!(approval.body, "Approval needed in Ops");
            assert_eq!(approval.banner_detail, "");
            for field in [
                approval.title.as_str(),
                approval.subtitle.as_deref().unwrap_or(""),
                approval.body.as_str(),
                approval.banner_title.as_str(),
                approval.banner_detail.as_str(),
            ] {
                assert!(
                    !field.contains(secret),
                    "approval notification leaked {secret:?} in {field:?} for command {command:?}"
                );
            }

            let sudo = prompt_notification_text(
                SessionEvent::SudoRequested {
                    prompt: SudoPrompt {
                        request_id: "sudo".into(),
                        command: command.into(),
                        replayed: false,
                    },
                },
                None,
                None,
            )
            .unwrap();
            assert_eq!(sudo.body, "Password requested by Hermes");
            assert_eq!(sudo.banner_detail, "");
            for field in [
                sudo.title.as_str(),
                sudo.subtitle.as_deref().unwrap_or(""),
                sudo.body.as_str(),
                sudo.banner_title.as_str(),
                sudo.banner_detail.as_str(),
            ] {
                assert!(
                    !field.contains(secret),
                    "sudo notification leaked {secret:?} in {field:?} for command {command:?}"
                );
            }
        }
    }

    #[test]
    fn formats_kanban_notification_identifier_and_text() {
        assert_eq!(
            kanban_notification_identifier("g1".into(), "release".into(), "t_42".into()),
            "kanban::g1::release::t_42"
        );
        let input = kanban_notification_text(
            KanbanNeed {
                gateway: Some("g1".into()),
                board: "release".into(),
                board_name: "Release".into(),
                task_id: "t_1".into(),
                title: "Choose region".into(),
                kind: KanbanNeedKind::Input,
                reason: Some("Which region?\n  eu-west or us-east ".into()),
            },
            Some("Prod".into()),
        );
        assert_eq!(input.title, "Needs your input");
        assert_eq!(input.subtitle.as_deref(), Some("Release · Prod"));
        assert_eq!(input.body, "Choose region — Which region? eu-west or us-east");

        let review_fallback = kanban_notification_text(
            KanbanNeed {
                gateway: None,
                board: "default".into(),
                board_name: "Default".into(),
                task_id: "t_2".into(),
                title: "Ship copy".into(),
                kind: KanbanNeedKind::Review,
                reason: Some("   ".into()),
            },
            None,
        );
        assert_eq!(review_fallback.title, "Waiting for your review");
        assert_eq!(review_fallback.subtitle.as_deref(), Some("Default"));
        assert_eq!(review_fallback.body, "Ship copy — Waiting for your review.");

        let long_reason = "x".repeat(200);
        let cut = kanban_notification_text(
            KanbanNeed {
                gateway: None,
                board: "default".into(),
                board_name: "".into(),
                task_id: "t_3".into(),
                title: "Long".into(),
                kind: KanbanNeedKind::Input,
                reason: Some(long_reason),
            },
            Some("Lab".into()),
        );
        assert_eq!(cut.subtitle.as_deref(), Some("default · Lab"));
        assert_eq!(cut.body.chars().count(), KANBAN_BODY_MAX_CHARS);
        assert!(cut.body.ends_with('…'));
    }
}
