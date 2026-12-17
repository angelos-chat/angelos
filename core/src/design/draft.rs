//! Pure draft-chat rules shared by Android, iOS and macOS desktop:
//! local draft lifecycle (Draft -> Creating -> Uploading -> Submitting -> Live | Failed),
//! retry resumption without duplicate `session.create`, 7-day expiry, per-gateway draft list
//! shaping and copy.
//!
//! Pure and exported through UniFFI; no I/O, no clock (time is an argument).

/// Drafts expire locally after 7 days without activity.
pub const DRAFT_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Title shown for an unnamed draft until the gateway names the session.
pub const DRAFT_DEFAULT_TITLE: &str = "New chat";

/// Row title for a local draft in the Drafts list.
pub const DRAFT_LIST_TITLE: &str = "New chat · draft";

/// Section header for local drafts in the Home list / desktop sidebar fold.
pub const DRAFT_SECTION_TITLE: &str = "Drafts · only on this device";

/// Header subtitle while the first send is in flight (variant B).
pub const DRAFT_STARTING_STATUS: &str = "Starting chat…";

/// Inline notice when any step of the first send fails.
pub const DRAFT_FAILED_NOTICE: &str = "Couldn't start the chat · Try again";

/// Inline notice when the gateway is offline while composing a draft.
pub const DRAFT_OFFLINE_NOTICE: &str = "Offline · will send when you tap send";

/// Which step of the first-send pipeline is running or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DraftSendStep {
    Create,
    Upload,
    Submit,
}

/// Lifecycle phase of a local draft chat.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DraftPhase {
    Draft,
    Creating,
    Uploading {
        session_id: String,
    },
    Submitting {
        session_id: String,
    },
    Live {
        session_id: String,
    },
    Failed {
        step: DraftSendStep,
        session_id: Option<String>,
        message: String,
    },
}

/// Events driving the draft-chat state machine.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DraftEvent {
    SendRequested {
        has_attachments: bool,
    },
    SessionCreated {
        session_id: String,
        has_attachments: bool,
    },
    AttachmentsUploaded,
    PromptSubmitted,
    StepFailed {
        message: String,
    },
    RetryRequested {
        has_attachments: bool,
    },
}

/// Pure execution plan for starting or retrying a draft's first send.
///
/// When `existing_session_id` is `Some`, `needs_create` is always `false`:
/// the caller MUST reuse that session and never call `session.create` again.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftRetryPlan {
    pub next_step: DraftSendStep,
    pub existing_session_id: Option<String>,
    pub needs_create: bool,
    pub needs_upload: bool,
}

/// Input describing one locally persisted draft for list shaping and expiry pruning.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftSummaryInput {
    pub id: String,
    pub gateway_id: String,
    pub profile: String,
    pub bot_label: String,
    #[uniffi(default = None)]
    pub project_id: Option<String>,
    #[uniffi(default = None)]
    pub project_label: Option<String>,
    pub text: String,
    pub attachment_count: u32,
    pub updated_at_secs: u64,
}

/// Shaped row for the local "Drafts · only on this device" section.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftListRow {
    pub id: String,
    pub gateway_id: String,
    pub profile: String,
    pub project_id: Option<String>,
    pub title: String,
    pub subtitle: String,
    pub preview: String,
    pub updated_at_secs: u64,
}

/// Advance the draft state machine by one event.
#[uniffi::export]
pub fn draft_transition(phase: DraftPhase, event: DraftEvent) -> DraftPhase {
    match (phase, event) {
        (DraftPhase::Draft, DraftEvent::SendRequested { .. }) => DraftPhase::Creating,
        (
            DraftPhase::Creating,
            DraftEvent::SessionCreated {
                session_id,
                has_attachments,
            },
        ) => {
            if has_attachments {
                DraftPhase::Uploading { session_id }
            } else {
                DraftPhase::Submitting { session_id }
            }
        }
        (DraftPhase::Creating, DraftEvent::StepFailed { message }) => DraftPhase::Failed {
            step: DraftSendStep::Create,
            session_id: None,
            message,
        },
        (DraftPhase::Uploading { session_id }, DraftEvent::AttachmentsUploaded) => {
            DraftPhase::Submitting { session_id }
        }
        (DraftPhase::Uploading { session_id }, DraftEvent::StepFailed { message }) => {
            DraftPhase::Failed {
                step: DraftSendStep::Upload,
                session_id: Some(session_id),
                message,
            }
        }
        (DraftPhase::Submitting { session_id }, DraftEvent::PromptSubmitted) => {
            DraftPhase::Live { session_id }
        }
        (DraftPhase::Submitting { session_id }, DraftEvent::StepFailed { message }) => {
            DraftPhase::Failed {
                step: DraftSendStep::Submit,
                session_id: Some(session_id),
                message,
            }
        }
        (
            DraftPhase::Failed {
                step, session_id, ..
            },
            DraftEvent::RetryRequested { has_attachments }
            | DraftEvent::SendRequested { has_attachments },
        ) => match session_id {
            Some(sid) => {
                if matches!(step, DraftSendStep::Upload) && has_attachments {
                    DraftPhase::Uploading { session_id: sid }
                } else {
                    DraftPhase::Submitting { session_id: sid }
                }
            }
            None => DraftPhase::Creating,
        },
        // Live or unrecognized transitions remain in their current phase.
        (other, _) => other,
    }
}

/// Determine what step to execute next when the user taps Send or Try again.
///
/// Returns `None` while a send is already in flight or the draft is already `Live`.
#[uniffi::export]
pub fn draft_retry_plan(phase: DraftPhase, has_attachments: bool) -> Option<DraftRetryPlan> {
    match phase {
        DraftPhase::Draft => Some(DraftRetryPlan {
            next_step: DraftSendStep::Create,
            existing_session_id: None,
            needs_create: true,
            needs_upload: has_attachments,
        }),
        DraftPhase::Failed {
            step, session_id, ..
        } => match session_id {
            Some(sid) => {
                let needs_upload = matches!(step, DraftSendStep::Upload) && has_attachments;
                Some(DraftRetryPlan {
                    next_step: if needs_upload {
                        DraftSendStep::Upload
                    } else {
                        DraftSendStep::Submit
                    },
                    existing_session_id: Some(sid),
                    needs_create: false,
                    needs_upload,
                })
            }
            None => Some(DraftRetryPlan {
                next_step: DraftSendStep::Create,
                existing_session_id: None,
                needs_create: true,
                needs_upload: has_attachments,
            }),
        },
        DraftPhase::Creating
        | DraftPhase::Uploading { .. }
        | DraftPhase::Submitting { .. }
        | DraftPhase::Live { .. } => None,
    }
}

/// Restore a persisted draft's phase after an app restart.
///
/// If `created_session_id` was persisted after `session.create` succeeded, this returns
/// `DraftPhase::Failed { step, session_id: Some(sid), .. }` so the next send resumes at
/// `Upload` (unless `attachments_uploaded` is true or `failed_step == Some(Submit)`) or
/// `Submit`, and never calls `session.create` a second time.
#[uniffi::export]
pub fn draft_restore_phase(
    created_session_id: Option<String>,
    failed_step: Option<DraftSendStep>,
    attachments_uploaded: bool,
) -> DraftPhase {
    let sid = created_session_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    match sid {
        Some(session_id) => {
            let step = if attachments_uploaded || matches!(failed_step, Some(DraftSendStep::Submit))
            {
                DraftSendStep::Submit
            } else {
                DraftSendStep::Upload
            };
            DraftPhase::Failed {
                step,
                session_id: Some(session_id),
                message: DRAFT_FAILED_NOTICE.to_owned(),
            }
        }
        None => DraftPhase::Draft,
    }
}

/// Whether a draft has content worth keeping in the local Drafts list (non-blank text or
/// at least one attachment). An empty draft vanishes when the user leaves it.
#[uniffi::export]
pub fn draft_has_content(text: String, attachment_count: u32) -> bool {
    !text.trim().is_empty() || attachment_count > 0
}

/// Whether a draft has reached or passed its 7-day local retention window.
#[uniffi::export]
pub fn draft_is_expired(updated_at_secs: u64, now_secs: u64) -> bool {
    now_secs >= updated_at_secs.saturating_add(DRAFT_TTL_SECS)
}

/// Whether the send button should be enabled for a draft.
/// Offline disables send; no auto-send on reconnect.
#[uniffi::export]
pub fn draft_can_send(
    phase: DraftPhase,
    text: String,
    attachment_count: u32,
    online: bool,
) -> bool {
    online
        && draft_has_content(text, attachment_count)
        && matches!(phase, DraftPhase::Draft | DraftPhase::Failed { .. })
}

/// Whether the draft is currently in flight (Creating / Uploading / Submitting).
#[uniffi::export]
pub fn draft_is_sending(phase: DraftPhase) -> bool {
    matches!(
        phase,
        DraftPhase::Creating | DraftPhase::Uploading { .. } | DraftPhase::Submitting { .. }
    )
}

/// Whether bot and project selection are locked (once send starts or a session id exists).
#[uniffi::export]
pub fn draft_identity_locked(phase: DraftPhase) -> bool {
    !matches!(
        phase,
        DraftPhase::Draft
            | DraftPhase::Failed {
                session_id: None,
                ..
            }
    )
}

/// Header subtitle for a draft chat screen (variant B).
#[uniffi::export]
pub fn draft_header_subtitle(
    phase: DraftPhase,
    project_label: Option<String>,
    bot_label: String,
) -> String {
    match phase {
        DraftPhase::Creating | DraftPhase::Uploading { .. } | DraftPhase::Submitting { .. } => {
            DRAFT_STARTING_STATUS.to_owned()
        }
        DraftPhase::Live { .. } => {
            let proj = project_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let bot = bot_label.trim();
            match (proj, bot.is_empty()) {
                (Some(p), false) => format!("{p} · {bot}"),
                (Some(p), true) => p.to_owned(),
                (None, false) => bot.to_owned(),
                (None, true) => "Hermes".to_owned(),
            }
        }
        DraftPhase::Draft | DraftPhase::Failed { .. } => "Draft".to_owned(),
    }
}

/// Inline composer notice for a draft (failure, offline, or pending upload count).
#[uniffi::export]
pub fn draft_composer_notice(
    phase: DraftPhase,
    online: bool,
    attachment_count: u32,
) -> Option<String> {
    if matches!(phase, DraftPhase::Failed { .. }) {
        return Some(DRAFT_FAILED_NOTICE.to_owned());
    }
    if !online {
        return Some(DRAFT_OFFLINE_NOTICE.to_owned());
    }
    match attachment_count {
        0 => None,
        1 => Some("1 file · will upload when you send".to_owned()),
        n => Some(format!("{n} files · will upload when you send")),
    }
}

/// Build the visible local Drafts list for `gateway_id` at `now_secs`.
///
/// Filters out other gateways, empty drafts, and expired (> 7 days) drafts, then sorts newest
/// first.
#[uniffi::export]
pub fn draft_list_rows(
    drafts: Vec<DraftSummaryInput>,
    gateway_id: String,
    now_secs: u64,
) -> Vec<DraftListRow> {
    let mut rows: Vec<DraftListRow> = drafts
        .into_iter()
        .filter(|d| {
            d.gateway_id == gateway_id
                && draft_has_content(d.text.clone(), d.attachment_count)
                && !draft_is_expired(d.updated_at_secs, now_secs)
        })
        .map(|d| {
            let bot = {
                let trimmed = d.bot_label.trim();
                if trimmed.is_empty() {
                    "Hermes"
                } else {
                    trimmed
                }
            };
            let proj = d
                .project_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let scope = match proj {
                Some(p) => format!("{bot} / {p}"),
                None => bot.to_owned(),
            };
            let subtitle = format!("{scope} · on this device");
            let preview = draft_preview_text(&d.text, d.attachment_count);
            DraftListRow {
                id: d.id,
                gateway_id: d.gateway_id,
                profile: if d.profile.trim().is_empty() {
                    "default".to_owned()
                } else {
                    d.profile.trim().to_owned()
                },
                project_id: d
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                title: DRAFT_LIST_TITLE.to_owned(),
                subtitle,
                preview,
                updated_at_secs: d.updated_at_secs,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        b.updated_at_secs
            .cmp(&a.updated_at_secs)
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// Return the ids of drafts that are empty or expired at `now_secs` and should be pruned from
/// local storage.
#[uniffi::export]
pub fn draft_prune_expired_ids(drafts: Vec<DraftSummaryInput>, now_secs: u64) -> Vec<String> {
    drafts
        .into_iter()
        .filter(|d| {
            !draft_has_content(d.text.clone(), d.attachment_count)
                || draft_is_expired(d.updated_at_secs, now_secs)
        })
        .map(|d| d.id)
        .collect()
}

fn draft_preview_text(text: &str, attachment_count: u32) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if !line.is_empty() {
        let mut chars = line.chars();
        let taken: String = chars.by_ref().take(120).collect();
        if chars.next().is_some() {
            format!("{taken}…")
        } else {
            taken
        }
    } else if attachment_count == 1 {
        "1 attachment".to_owned()
    } else if attachment_count > 1 {
        format!("{attachment_count} attachments")
    } else {
        String::new()
    }
}

#[uniffi::export]
pub fn draft_section_title() -> String {
    DRAFT_SECTION_TITLE.to_owned()
}

#[uniffi::export]
pub fn draft_default_title() -> String {
    DRAFT_DEFAULT_TITLE.to_owned()
}

#[uniffi::export]
pub fn draft_starting_status() -> String {
    DRAFT_STARTING_STATUS.to_owned()
}

#[uniffi::export]
pub fn draft_failed_notice() -> String {
    DRAFT_FAILED_NOTICE.to_owned()
}

#[uniffi::export]
pub fn draft_offline_notice() -> String {
    DRAFT_OFFLINE_NOTICE.to_owned()
}

#[uniffi::export]
pub fn draft_ttl_secs() -> u64 {
    DRAFT_TTL_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_without_attachments() {
        let p = DraftPhase::Draft;
        let plan = draft_retry_plan(p.clone(), false).unwrap();
        assert_eq!(plan.next_step, DraftSendStep::Create);
        assert!(plan.needs_create);
        assert!(!plan.needs_upload);
        assert_eq!(plan.existing_session_id, None);

        let p = draft_transition(p, DraftEvent::SendRequested { has_attachments: false });
        assert_eq!(p, DraftPhase::Creating);
        assert!(draft_is_sending(p.clone()));
        assert!(draft_identity_locked(p.clone()));
        assert_eq!(
            draft_header_subtitle(p.clone(), None, "Hermes".into()),
            "Starting chat…"
        );

        let p = draft_transition(
            p,
            DraftEvent::SessionCreated {
                session_id: "s1".into(),
                has_attachments: false,
            },
        );
        assert_eq!(
            p,
            DraftPhase::Submitting {
                session_id: "s1".into()
            }
        );

        let p = draft_transition(p, DraftEvent::PromptSubmitted);
        assert_eq!(
            p,
            DraftPhase::Live {
                session_id: "s1".into()
            }
        );
        assert!(draft_retry_plan(p.clone(), false).is_none());
        assert!(!draft_is_sending(p.clone()));
        assert!(draft_identity_locked(p));
    }

    #[test]
    fn happy_path_with_attachments() {
        let p = draft_transition(
            DraftPhase::Draft,
            DraftEvent::SendRequested { has_attachments: true },
        );
        let p = draft_transition(
            p,
            DraftEvent::SessionCreated {
                session_id: "s2".into(),
                has_attachments: true,
            },
        );
        assert_eq!(
            p,
            DraftPhase::Uploading {
                session_id: "s2".into()
            }
        );
        let p = draft_transition(p, DraftEvent::AttachmentsUploaded);
        assert_eq!(
            p,
            DraftPhase::Submitting {
                session_id: "s2".into()
            }
        );
        let p = draft_transition(p, DraftEvent::PromptSubmitted);
        assert_eq!(
            p,
            DraftPhase::Live {
                session_id: "s2".into()
            }
        );
    }

    #[test]
    fn retry_after_create_failure_retries_create() {
        let p = draft_transition(
            DraftPhase::Creating,
            DraftEvent::StepFailed {
                message: "timeout".into(),
            },
        );
        assert_eq!(
            p,
            DraftPhase::Failed {
                step: DraftSendStep::Create,
                session_id: None,
                message: "timeout".into(),
            }
        );
        assert!(!draft_identity_locked(p.clone()));
        let plan = draft_retry_plan(p.clone(), true).unwrap();
        assert!(plan.needs_create);
        assert_eq!(plan.next_step, DraftSendStep::Create);
        assert_eq!(plan.existing_session_id, None);
        assert_eq!(
            draft_transition(p, DraftEvent::RetryRequested { has_attachments: true }),
            DraftPhase::Creating
        );
    }

    #[test]
    fn retry_after_upload_failure_keeps_session_and_skips_create() {
        let p = draft_transition(
            DraftPhase::Uploading {
                session_id: "s3".into(),
            },
            DraftEvent::StepFailed {
                message: "upload failed".into(),
            },
        );
        assert_eq!(
            p,
            DraftPhase::Failed {
                step: DraftSendStep::Upload,
                session_id: Some("s3".into()),
                message: "upload failed".into(),
            }
        );
        // Identity is locked once session exists on the gateway.
        assert!(draft_identity_locked(p.clone()));

        let plan = draft_retry_plan(p.clone(), true).unwrap();
        assert!(!plan.needs_create);
        assert!(plan.needs_upload);
        assert_eq!(plan.next_step, DraftSendStep::Upload);
        assert_eq!(plan.existing_session_id.as_deref(), Some("s3"));

        let resumed = draft_transition(p, DraftEvent::RetryRequested { has_attachments: true });
        assert_eq!(
            resumed,
            DraftPhase::Uploading {
                session_id: "s3".into()
            }
        );
    }

    #[test]
    fn retry_after_submit_failure_keeps_session_and_skips_create_and_upload() {
        let p = draft_transition(
            DraftPhase::Submitting {
                session_id: "s4".into(),
            },
            DraftEvent::StepFailed {
                message: "rpc error".into(),
            },
        );
        let plan = draft_retry_plan(p.clone(), true).unwrap();
        assert!(!plan.needs_create);
        assert!(!plan.needs_upload);
        assert_eq!(plan.next_step, DraftSendStep::Submit);
        assert_eq!(plan.existing_session_id.as_deref(), Some("s4"));

        let resumed = draft_transition(p, DraftEvent::RetryRequested { has_attachments: true });
        assert_eq!(
            resumed,
            DraftPhase::Submitting {
                session_id: "s4".into()
            }
        );
    }

    #[test]
    fn offline_disables_send_and_shows_notice() {
        assert!(!draft_can_send(DraftPhase::Draft, "hi".into(), 0, false));
        assert!(draft_can_send(DraftPhase::Draft, "hi".into(), 0, true));
        assert!(!draft_can_send(DraftPhase::Draft, "   ".into(), 0, true));
        assert!(draft_can_send(DraftPhase::Draft, "".into(), 1, true));
        assert_eq!(
            draft_composer_notice(DraftPhase::Draft, false, 0).as_deref(),
            Some("Offline · will send when you tap send")
        );
        assert_eq!(
            draft_composer_notice(
                DraftPhase::Failed {
                    step: DraftSendStep::Create,
                    session_id: None,
                    message: "err".into(),
                },
                true,
                2
            )
            .as_deref(),
            Some("Couldn't start the chat · Try again")
        );
        assert_eq!(
            draft_composer_notice(DraftPhase::Draft, true, 2).as_deref(),
            Some("2 files · will upload when you send")
        );
    }

    #[test]
    fn expiry_and_list_rows_filter_per_gateway_empty_and_7_day_ttl() {
        let now = 1_000_000;
        let expired_at = now - DRAFT_TTL_SECS;
        let fresh_at = now - DRAFT_TTL_SECS + 1;
        assert!(draft_is_expired(expired_at, now));
        assert!(!draft_is_expired(fresh_at, now));

        let inputs = vec![
            DraftSummaryInput {
                id: "d-empty".into(),
                gateway_id: "g1".into(),
                profile: "default".into(),
                bot_label: "Hermes".into(),
                project_id: None,
                project_label: None,
                text: "   ".into(),
                attachment_count: 0,
                updated_at_secs: now - 10,
            },
            DraftSummaryInput {
                id: "d-expired".into(),
                gateway_id: "g1".into(),
                profile: "default".into(),
                bot_label: "Hermes".into(),
                project_id: None,
                project_label: None,
                text: "old".into(),
                attachment_count: 0,
                updated_at_secs: expired_at,
            },
            DraftSummaryInput {
                id: "d-other-gw".into(),
                gateway_id: "g2".into(),
                profile: "default".into(),
                bot_label: "Hermes".into(),
                project_id: None,
                project_label: None,
                text: "elsewhere".into(),
                attachment_count: 0,
                updated_at_secs: now - 5,
            },
            DraftSummaryInput {
                id: "d-proj".into(),
                gateway_id: "g1".into(),
                profile: "marketing".into(),
                bot_label: "Marketing".into(),
                project_id: Some("p1".into()),
                project_label: Some("Nimbus".into()),
                text: "Launch copy".into(),
                attachment_count: 0,
                updated_at_secs: now - 20,
            },
            DraftSummaryInput {
                id: "d-attach".into(),
                gateway_id: "g1".into(),
                profile: "default".into(),
                bot_label: "Hermes".into(),
                project_id: None,
                project_label: None,
                text: "".into(),
                attachment_count: 2,
                updated_at_secs: now - 5,
            },
        ];

        let rows = draft_list_rows(inputs.clone(), "g1".into(), now);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "d-attach");
        assert_eq!(rows[0].title, "New chat · draft");
        assert_eq!(rows[0].subtitle, "Hermes · on this device");
        assert_eq!(rows[0].preview, "2 attachments");

        assert_eq!(rows[1].id, "d-proj");
        assert_eq!(rows[1].subtitle, "Marketing / Nimbus · on this device");
        assert_eq!(rows[1].preview, "Launch copy");

        let pruned = draft_prune_expired_ids(inputs, now);
        assert_eq!(pruned, vec!["d-empty".to_owned(), "d-expired".to_owned()]);
    }

    #[test]
    fn restore_phase_after_restart_resumes_without_second_create() {
        // Never created -> plain Draft
        let fresh = draft_restore_phase(None, None, false);
        assert_eq!(fresh, DraftPhase::Draft);
        let fresh_plan = draft_retry_plan(fresh, true).unwrap();
        assert!(fresh_plan.needs_create);

        // Killed after create succeeded (before upload finished) -> resumes at Upload, no create
        let after_create = draft_restore_phase(Some("sess-1".into()), None, false);
        assert!(draft_identity_locked(after_create.clone()));
        let upload_plan = draft_retry_plan(after_create.clone(), true).unwrap();
        assert!(!upload_plan.needs_create);
        assert!(upload_plan.needs_upload);
        assert_eq!(upload_plan.existing_session_id.as_deref(), Some("sess-1"));
        assert_eq!(upload_plan.next_step, DraftSendStep::Upload);

        // Same restored draft without attachments -> resumes at Submit, no create, no upload
        let no_attach_plan = draft_retry_plan(after_create, false).unwrap();
        assert!(!no_attach_plan.needs_create);
        assert!(!no_attach_plan.needs_upload);
        assert_eq!(no_attach_plan.next_step, DraftSendStep::Submit);

        // Killed after upload succeeded (or failed at Submit) -> resumes at Submit, no re-upload
        let after_upload =
            draft_restore_phase(Some("sess-1".into()), Some(DraftSendStep::Submit), true);
        let submit_plan = draft_retry_plan(after_upload, true).unwrap();
        assert!(!submit_plan.needs_create);
        assert!(!submit_plan.needs_upload);
        assert_eq!(submit_plan.existing_session_id.as_deref(), Some("sess-1"));
        assert_eq!(submit_plan.next_step, DraftSendStep::Submit);
    }
}
