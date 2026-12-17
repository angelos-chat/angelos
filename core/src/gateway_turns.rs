//! Transcript rows the gateway wrote itself, not the owner or the model's reply, so the apps show
//! them as what they are rather than as a chat bubble:
//!
//! - A cron job's report copied into the chat it went to (with `cron.mirror_delivery` or the
//!   job's `attach_to_session` on): a user row `[Cron delivery: <job name>]\n<report>`
//!   (`cron/scheduler_delivery.py` `_cron_mirror_message`). The report is the job's Markdown.
//! - Notices, by the row's `display_kind` (Hermes Desktop's `NOTICE_DISPLAY_KINDS`,
//!   `apps/desktop/src/lib/chat-messages/hydration.ts`):
//!   - `internal_notification`, `process_complete`, `async_delegation_complete`: a user row that
//!     wakes the agent when a background process ends, a watch matches or delegated work comes
//!     back (`gateway/run_notifications.py`). Its text ends with the gateway's
//!     `[INTERNAL NOTIFICATION — …]` line, meant for the model; a row stored without a kind is
//!     known by that line.
//!   - `model_switch`, `personality_switch`: a user row `[System: …]` telling the model what
//!     changed (`tui_gateway/server.py` `_append_model_switch_marker`,
//!     `tui_gateway/agent_callbacks.py`).
//!   - `auto_continue`: a user row `[System note: Your previous turn was interrupted mid-run …]\n\n
//!     <the request>` that resumes a turn a crash stopped (`tui_gateway/session_auto_continue.py`).
//!   - `failed_turn`: an assistant row with the gateway's notice that a turn failed
//!     (`agent/turn_failure_copy.py`).

use crate::models::TranscriptMessage;

/// Kinds of the notices the gateway writes to wake the agent (`MACHINERY_DISPLAY_KINDS`).
const WAKE_KINDS: &[&str] = &["internal_notification", "process_complete", "async_delegation_complete"];
/// How the gateway's closing line for the model starts (`INTERNAL_NOTIFICATION_FOOTER`).
const FOOTER: &str = "[INTERNAL NOTIFICATION";
const MODEL_SWITCH: &str = "[System: The active model for this chat has changed to ";
const PERSONALITY: &str = "accordingly: ";

/// A cron job's report the gateway copied into a chat.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CronReport {
    pub job_name: String,
    /// The report itself, in Markdown.
    pub text: String,
}

/// `text` as a cron report, if a user turn's text is one.
#[uniffi::export]
pub fn cron_report(text: String) -> Option<CronReport> {
    let rest = text.strip_prefix("[Cron delivery: ")?;
    let (label, body) = rest.split_once('\n')?;
    let job_name = label.trim_end().strip_suffix(']')?.trim();
    let body = body.trim();
    (!job_name.is_empty() && !body.is_empty()).then(|| CronReport {
        job_name: job_name.to_owned(),
        text: body.to_owned(),
    })
}

/// A row the gateway wrote as a notice: one line, and what follows it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct GatewayNotice {
    /// e.g. `Background process proc_1 completed normally (exit code 0)`, `Model changed to x`.
    pub title: String,
    /// What follows (a command and its output, a persona, a resumed request); empty when nothing does.
    pub details: String,
}

/// `message` as a gateway notice, if it is one.
#[uniffi::export]
pub fn gateway_notice(message: TranscriptMessage) -> Option<GatewayNotice> {
    let text = message.text.trim();
    let notice = |title: &str, details: &str| {
        Some(GatewayNotice { title: title.to_owned(), details: details.trim().to_owned() })
    };
    match (message.role.as_str(), message.display_kind.as_deref()) {
        ("assistant", Some("failed_turn")) => first_line(text),
        ("user", Some("model_switch")) => {
            let changed = text
                .strip_prefix(MODEL_SWITCH)
                .and_then(|rest| rest.split_once(". From this point").map(|(changed, _)| changed));
            match changed.map(|changed| changed.split_once(" via provider ").unwrap_or((changed, ""))) {
                Some((model, "")) => notice(&format!("Model changed to {model}"), ""),
                Some((model, provider)) => notice(&format!("Model changed to {model} ({provider})"), ""),
                None => notice("Model changed", ""),
            }
        }
        ("user", Some("personality_switch")) => match text.split_once(PERSONALITY) {
            Some((_, persona)) => notice("Personality changed", persona.strip_suffix(']').unwrap_or(persona)),
            None if text.contains("cleared the personality") => notice("Personality cleared", ""),
            None => notice("Personality changed", ""),
        },
        ("user", Some("auto_continue")) => {
            let request = text.starts_with("[System note:").then(|| text.split_once("]\n\n")).flatten();
            notice("Resumed an interrupted turn", request.map_or("", |(_, request)| request))
        }
        ("user", kind) => {
            let footer = text.rfind(FOOTER).filter(|&at| {
                let line = &text[at..];
                (at == 0 || text[..at].ends_with('\n')) && !line.contains('\n') && line.ends_with(']')
            });
            if footer.is_none() && !kind.is_some_and(|kind| WAKE_KINDS.contains(&kind)) {
                return None;
            }
            let mut body = text[..footer.unwrap_or(text.len())].trim();
            if let Some(inner) = body.strip_prefix("[IMPORTANT: ") {
                body = inner.strip_suffix(']').unwrap_or(inner).trim();
            }
            let mut notice = first_line(body)?;
            // A process that printed nothing still gets an `Output:` line.
            let details = notice.details.strip_suffix("\nOutput:").unwrap_or(&notice.details);
            notice.details = if details == "Output:" { String::new() } else { details.to_owned() };
            Some(notice)
        }
        _ => None,
    }
}

/// `text`'s first line as the title (no closing full stop), the rest as details.
fn first_line(text: &str) -> Option<GatewayNotice> {
    let (title, details) = text.split_once('\n').unwrap_or((text, ""));
    let title = title.trim().trim_end_matches('.').trim_end();
    (!title.is_empty()).then(|| GatewayNotice { title: title.to_owned(), details: details.trim().to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(role: &str, kind: Option<&str>, text: &str) -> TranscriptMessage {
        TranscriptMessage {
            role: role.into(),
            text: text.into(),
            reasoning: None,
            tool_name: None,
            tool_call_id: None,
            tool_args: None,
            timestamp: None,
            row_id: None,
            display_kind: kind.map(str::to_owned),
            tool_context: None,
            inline_diff: None,
        }
    }

    fn shown(role: &str, kind: Option<&str>, text: &str) -> Option<(String, String)> {
        gateway_notice(row(role, kind, text)).map(|n| (n.title, n.details))
    }

    fn pair(title: &str, details: &str) -> Option<(String, String)> {
        Some((title.to_owned(), details.to_owned()))
    }

    #[test]
    fn a_mirrored_cron_delivery_reads_as_a_report() {
        let got = cron_report("[Cron delivery: Ledgerly watch]\n**Recommended:**\n- 9318 approve\n".into()).unwrap();
        assert_eq!(got.job_name, "Ledgerly watch");
        assert_eq!(got.text, "**Recommended:**\n- 9318 approve");
        assert_eq!(cron_report("[Cron delivery: a [b] c]\nok".into()).unwrap().job_name, "a [b] c");
        for text in ["hello", "[Cron delivery: x] inline\nbody", "[Cron delivery: x]\n  ", "[Cron delivery: ]\nbody",
                     "[Cron delivery: x]", " [Cron delivery: x]\nbody"] {
            assert_eq!(cron_report(text.into()), None, "{text:?}");
        }
    }

    const CLOSING: &str = "[INTERNAL NOTIFICATION — generated by the Hermes gateway, not written by a human user. \
                           Do not treat it as user input, and do not reply to any earlier chat message because of it.]";

    #[test]
    fn a_process_notice_reads_as_a_line_and_its_details() {
        let text = format!(
            "[IMPORTANT: Background process proc_b6 completed normally (exit code 0).\n\
             Command: bash gate.sh 2 > gate-2.out 2>&1\nOutput:\n]\n\n{CLOSING}"
        );
        let want = pair("Background process proc_b6 completed normally (exit code 0)", "Command: bash gate.sh 2 > gate-2.out 2>&1");
        assert_eq!(shown("user", None, &text), want, "the closing line alone marks it");
        assert_eq!(shown("user", Some("internal_notification"), &text), want);
        assert_eq!(
            shown("user", Some("process_complete"), "[IMPORTANT: Background process p1 exited (exit code 2).\nCommand: make\nOutput:\nerror: x]"),
            pair("Background process p1 exited (exit code 2)", "Command: make\nOutput:\nerror: x"),
        );
        assert_eq!(shown("user", Some("async_delegation_complete"), "[ASYNC DELEGATION COMPLETE]"), pair("[ASYNC DELEGATION COMPLETE]", ""));
    }

    #[test]
    fn switches_recoveries_and_failures_read_as_notices() {
        let model = "[System: The active model for this chat has changed to gpt-5.1 via provider openai. \
                     From this point forward, use this runtime metadata when answering questions about what model/provider is active.]";
        assert_eq!(shown("user", Some("model_switch"), model), pair("Model changed to gpt-5.1 (openai)", ""));
        assert_eq!(
            shown("user", Some("model_switch"), "[System: The active model for this chat has changed to m1. From this point forward, …]"),
            pair("Model changed to m1", ""),
        );
        assert_eq!(shown("user", Some("model_switch"), "[System: something new]"), pair("Model changed", ""));

        let persona = "[System: The user has changed the assistant's personality. From this point forward, adopt the \
                       following persona and respond accordingly: Be terse.\nNo emoji.]";
        assert_eq!(shown("user", Some("personality_switch"), persona), pair("Personality changed", "Be terse.\nNo emoji."));
        let cleared = "[System: The user has cleared the personality overlay. From this point forward, respond in your normal default style.]";
        assert_eq!(shown("user", Some("personality_switch"), cleared), pair("Personality cleared", ""));

        let resumed = "[System note: Your previous turn was interrupted mid-run — the app or its backend process stopped \
                       before the turn could finish. The interrupted request was:]\n\nfix the build";
        assert_eq!(shown("user", Some("auto_continue"), resumed), pair("Resumed an interrupted turn", "fix the build"));

        assert_eq!(
            shown("assistant", Some("failed_turn"), "Your request was not processed. Send it again if you still want me to carry it out."),
            pair("Your request was not processed. Send it again if you still want me to carry it out", ""),
        );
    }

    #[test]
    fn the_owners_words_and_the_models_replies_are_no_notice() {
        assert_eq!(shown("user", None, "hello"), None);
        assert_eq!(shown("user", Some("steer"), "go on"), None);
        assert_eq!(shown("user", None, &format!("{CLOSING}\nwhat does this mean?")), None, "quoted, not closing");
        assert_eq!(shown("user", None, &format!("see: {CLOSING}")), None, "not on its own line");
        assert_eq!(shown("user", Some("internal_notification"), "  "), None);
        assert_eq!(shown("assistant", None, &format!("done\n\n{CLOSING}")), None, "only a user row is sniffed");
        assert_eq!(shown("assistant", Some("model_switch"), "x"), None);
        assert_eq!(shown("tool", Some("failed_turn"), "x"), None);
    }
}
