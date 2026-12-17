//! Local draft chat state, 7-day JSON persistence, and P1 share-picker page state for desktop.
//!
//! Pure over `hermes_core::design::draft` and `hermes_core::design::share`, compiled in both the
//! macOS GPUI app and the Linux `portable` crate so unit tests run on every platform.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use hermes_core::{
    CreateSessionOptions, ProjectNode, PromptAttachment, RosterBot, SessionSummary,
    design::{
        DraftEvent, DraftListRow, DraftPhase, DraftRetryPlan, DraftSendStep, DraftSummaryInput,
        ShareProjectDestination, draft_has_content, draft_is_sending, draft_list_rows,
        draft_prune_expired_ids, draft_restore_phase, draft_retry_plan, draft_transition,
        share_all_projects, share_destinations_with_projects, share_project_chats,
        SHARE_MAX_PROJECTS, SHARE_MAX_RECENT,
    },
};
use serde::{Deserialize, Serialize};

/// Serializable `PromptAttachment` row cached after a draft's Upload step succeeds so retrying a
/// failed Submit never re-uploads files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedAttachmentRow {
    pub path: String,
    pub mime: String,
}

impl From<&PromptAttachment> for UploadedAttachmentRow {
    fn from(att: &PromptAttachment) -> Self {
        Self {
            path: att.path.clone(),
            mime: att.mime.clone(),
        }
    }
}

impl From<&UploadedAttachmentRow> for PromptAttachment {
    fn from(row: &UploadedAttachmentRow) -> Self {
        Self {
            path: row.path.clone(),
            mime: row.mime.clone(),
        }
    }
}

/// Cached attachment upload batch for a local draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedDraftBatch {
    /// Absent in older caches that baked the original composer text into the prompt.
    pub references: Option<Vec<String>>,
    pub files: Vec<UploadedAttachmentRow>,
    pub notes: Vec<String>,
}

impl UploadedDraftBatch {
    pub fn prompt(&self, text: &str) -> Option<String> {
        let mut parts = self.references.clone()?;
        if !text.is_empty() {
            parts.push(text.to_owned());
        }
        Some(parts.join("\n\n"))
    }
}

/// Resume failures must preserve the next *actual* step, even for an incomplete disk cache.
pub fn draft_resume_step(
    has_files: bool,
    needs_upload: bool,
    batch: Option<&UploadedDraftBatch>,
) -> DraftSendStep {
    if has_files && (needs_upload || batch.and_then(|b| b.references.as_ref()).is_none()) {
        DraftSendStep::Upload
    } else {
        DraftSendStep::Submit
    }
}

/// One local draft chat held on this device until its first send succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalDraft {
    pub id: String,
    pub gateway: String,
    pub profile: String,
    pub project_id: Option<String>,
    pub project_label: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning: Option<String>,
    pub fast: Option<bool>,
    pub text: String,
    pub attachments: Vec<PathBuf>,
    pub updated_at_secs: u64,
    #[serde(default = "next_request_id")]
    pub create_request_id: String,
    #[serde(default)]
    pub created_session_id: Option<String>,
    #[serde(default)]
    pub failed_step: Option<String>,
    #[serde(default)]
    pub uploaded_batch: Option<UploadedDraftBatch>,
    #[serde(skip, default = "default_draft_phase")]
    pub phase: DraftPhase,
}

fn default_draft_phase() -> DraftPhase {
    DraftPhase::Draft
}

impl Default for LocalDraft {
    fn default() -> Self {
        Self {
            id: String::new(),
            gateway: String::new(),
            profile: "default".into(),
            project_id: None,
            project_label: None,
            cwd: None,
            model: None,
            provider: None,
            reasoning: None,
            fast: None,
            text: String::new(),
            attachments: Vec::new(),
            updated_at_secs: now_secs(),
            create_request_id: next_request_id(),
            created_session_id: None,
            failed_step: None,
            uploaded_batch: None,
            phase: DraftPhase::Draft,
        }
    }
}

impl LocalDraft {
    pub fn new(
        id: String,
        gateway: String,
        profile: Option<String>,
        project_id: Option<String>,
        project_label: Option<String>,
        cwd: Option<String>,
    ) -> Self {
        let profile = profile
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "default".into());
        Self {
            id,
            gateway,
            profile,
            project_id: project_id.filter(|s| !s.trim().is_empty()),
            project_label: project_label.filter(|s| !s.trim().is_empty()),
            cwd: cwd.filter(|s| !s.trim().is_empty()),
            updated_at_secs: now_secs(),
            create_request_id: next_request_id(),
            created_session_id: None,
            failed_step: None,
            uploaded_batch: None,
            phase: DraftPhase::Draft,
            ..Default::default()
        }
    }

    pub fn has_content(&self) -> bool {
        draft_has_content(self.text.clone(), self.attachments.len() as u32)
    }

    pub fn create_options(&self) -> CreateSessionOptions {
        CreateSessionOptions {
            model: self.model.clone(),
            provider: self.provider.clone(),
            reasoning: self.reasoning.clone(),
            fast: self.fast,
            cwd: self.cwd.clone(),
            project_id: self.project_id.clone(),
            request_id: Some(self.create_request_id.clone()),
            ..Default::default()
        }
    }

    pub fn set_attachments(&mut self, paths: &[PathBuf]) {
        if self.attachments != paths {
            self.attachments = paths.to_vec();
            self.uploaded_batch = None;
        }
        self.validate_upload_cache();
    }

    fn validate_upload_cache(&mut self) {
        // A legacy or missing batch cannot satisfy a submit retry with files.
        if self.uploaded_batch.as_ref().is_some_and(|b| b.references.is_none()) {
            self.uploaded_batch = None;
        }
        if !self.attachments.is_empty() && self.uploaded_batch.is_none()
            && let DraftPhase::Failed { step, session_id: Some(_), .. } = &mut self.phase
        {
            *step = DraftSendStep::Upload;
            self.sync_persisted_phase_fields();
        }
    }

    pub fn retry_plan(&self) -> Option<DraftRetryPlan> {
        draft_retry_plan(self.phase.clone(), !self.attachments.is_empty())
    }

    pub fn apply(&mut self, event: DraftEvent) {
        self.phase = draft_transition(self.phase.clone(), event);
        self.sync_persisted_phase_fields();
    }

    pub fn sync_persisted_phase_fields(&mut self) {
        match &self.phase {
            DraftPhase::Uploading { session_id } => {
                self.created_session_id = Some(session_id.clone());
                self.failed_step = Some("upload".into());
            }
            DraftPhase::Submitting { session_id } => {
                self.created_session_id = Some(session_id.clone());
                self.failed_step = Some("submit".into());
            }
            DraftPhase::Live { session_id } => {
                self.created_session_id = Some(session_id.clone());
                self.failed_step = None;
            }
            DraftPhase::Failed {
                step, session_id, ..
            } => {
                if let Some(sid) = session_id {
                    self.created_session_id = Some(sid.clone());
                }
                self.failed_step = Some(encode_step(*step).into());
            }
            DraftPhase::Draft | DraftPhase::Creating => {}
        }
    }

    pub fn restore_phase_from_disk(&mut self) {
        self.phase = draft_restore_phase(
            self.created_session_id.clone(),
            decode_step(self.failed_step.as_deref()),
            self.uploaded_batch.is_some(),
        );
    }

    pub fn is_sending(&self) -> bool {
        draft_is_sending(self.phase.clone())
    }
}

fn encode_step(step: DraftSendStep) -> &'static str {
    match step {
        DraftSendStep::Create => "create",
        DraftSendStep::Upload => "upload",
        DraftSendStep::Submit => "submit",
    }
}

fn decode_step(raw: Option<&str>) -> Option<DraftSendStep> {
    match raw {
        Some("create") => Some(DraftSendStep::Create),
        Some("upload") => Some(DraftSendStep::Upload),
        Some("submit") => Some(DraftSendStep::Submit),
        _ => None,
    }
}

/// On-device persistence for desktop drafts (per gateway, 7-day TTL).
#[derive(Debug, Default)]
pub struct DraftStore {
    path: Option<PathBuf>,
    records: HashMap<String, LocalDraft>,
}

impl DraftStore {
    pub fn load(path: Option<PathBuf>, now: u64) -> Self {
        let mut store = Self {
            path,
            records: HashMap::new(),
        };
        if let Some(p) = &store.path
            && let Ok(bytes) = std::fs::read(p)
            && let Ok(list) = serde_json::from_slice::<Vec<LocalDraft>>(&bytes)
        {
            for mut d in list {
                if d.create_request_id.trim().is_empty() {
                    d.create_request_id = next_request_id();
                }
                d.restore_phase_from_disk();
                d.validate_upload_cache();
                store.records.insert(d.id.clone(), d);
            }
            store.prune(now);
        }
        store
    }

    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn attachment_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.records.values().flat_map(|d| d.attachments.iter())
    }

    pub fn update_send(&mut self, id: &str, change: impl FnOnce(&mut LocalDraft)) -> Option<LocalDraft> {
        let mut draft = self.get(id)?.clone();
        change(&mut draft);
        self.save_or_vanish(&draft, now_secs());
        Some(draft)
    }

    pub fn save_or_vanish(&mut self, draft: &LocalDraft, now: u64) -> bool {
        if !draft.has_content() && draft.created_session_id.is_none() {
            self.records.remove(&draft.id);
        } else {
            let mut copy = draft.clone();
            copy.sync_persisted_phase_fields();
            copy.updated_at_secs = now;
            self.records.insert(copy.id.clone(), copy);
        }
        self.persist().is_ok()
    }

    pub fn remove(&mut self, id: &str) {
        if self.records.remove(id).is_some() {
            let _ = self.persist();
        }
    }

    pub fn remove_gateway(&mut self, gateway_id: &str) {
        let before = self.records.len();
        self.records.retain(|_, d| d.gateway != gateway_id);
        if self.records.len() != before {
            let _ = self.persist();
        }
    }

    pub fn keep_gateways<'a>(&mut self, gateways: impl IntoIterator<Item = &'a str>) {
        let kept: HashSet<&str> = gateways.into_iter().collect();
        let before = self.records.len();
        self.records
            .retain(|_, d| kept.contains(d.gateway.as_str()));
        if self.records.len() != before {
            let _ = self.persist();
        }
    }

    pub fn get(&self, id: &str) -> Option<&LocalDraft> {
        self.records.get(id)
    }

    pub fn rows_for(
        &self,
        gateway_id: &str,
        bot_label: impl Fn(&str) -> String,
        now: u64,
    ) -> Vec<DraftListRow> {
        let inputs = self
            .records
            .values()
            .map(|d| DraftSummaryInput {
                id: d.id.clone(),
                gateway_id: d.gateway.clone(),
                profile: d.profile.clone(),
                bot_label: bot_label(&d.profile),
                project_id: d.project_id.clone(),
                project_label: d.project_label.clone(),
                text: d.text.clone(),
                attachment_count: d.attachments.len() as u32,
                updated_at_secs: d.updated_at_secs,
            })
            .collect();
        draft_list_rows(inputs, gateway_id.to_owned(), now)
    }

    pub fn prune(&mut self, now: u64) {
        let inputs = self
            .records
            .values()
            .map(|d| DraftSummaryInput {
                id: d.id.clone(),
                gateway_id: d.gateway.clone(),
                profile: d.profile.clone(),
                bot_label: d.profile.clone(),
                project_id: d.project_id.clone(),
                project_label: d.project_label.clone(),
                text: d.text.clone(),
                attachment_count: d.attachments.len() as u32,
                updated_at_secs: d.updated_at_secs,
            })
            .collect();
        let expired = draft_prune_expired_ids(inputs, now);
        if !expired.is_empty() {
            for id in expired {
                self.records.remove(&id);
            }
            let _ = self.persist();
        }
    }

    fn persist(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if self.records.is_empty() {
            let _ = std::fs::remove_file(path);
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let bytes = serde_json::to_vec(&self.records.values().collect::<Vec<_>>())?;
        write_atomic(path, &bytes)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn next_draft_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("draft-{}-{}", now_secs(), SEQ.fetch_add(1, Ordering::Relaxed))
}

pub fn next_request_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REQ_SEQ: AtomicU64 = AtomicU64::new(1);
    format!(
        "draft-req-{}-{}-{}",
        std::process::id(),
        now_secs(),
        REQ_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

/// P1 navigation stack inside the desktop share picker sheet (depth 0 or 1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SharePickerPage {
    #[default]
    Root,
    AllProjects,
    Project(ShareProjectDestination),
}

impl SharePickerPage {
    pub fn open_project(&mut self, project: ShareProjectDestination) {
        *self = Self::Project(project);
    }

    pub fn open_all_projects(&mut self) {
        *self = Self::AllProjects;
    }

    pub fn back(&mut self) {
        *self = Self::Root;
    }
}

/// Helper used by desktop share picker and its tests to compute the P1 destination list.
pub fn desktop_share_destinations(
    sessions: Vec<SessionSummary>,
    bots: Vec<RosterBot>,
    projects: Vec<ProjectNode>,
    query: String,
) -> hermes_core::ShareDestinationList {
    share_destinations_with_projects(
        sessions,
        bots,
        projects,
        query,
        SHARE_MAX_RECENT,
        SHARE_MAX_PROJECTS,
    )
}

pub fn desktop_share_project_chats(
    project: ProjectNode,
    sessions: Vec<SessionSummary>,
    bots: Vec<RosterBot>,
    query: String,
) -> Vec<hermes_core::ShareChatDestination> {
    share_project_chats(project, sessions, bots, query)
}

pub fn desktop_share_all_projects(
    projects: Vec<ProjectNode>,
    query: String,
) -> Vec<ShareProjectDestination> {
    share_all_projects(projects, query)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::design::DRAFT_TTL_SECS;

    #[test]
    fn draft_lifecycle_retry_and_7_day_expiry() {
        let now = 1_700_000_000u64;
        let mut store = DraftStore::in_memory();

        // Empty draft vanishes on leave
        let empty = LocalDraft::new("d0".into(), "g1".into(), None, None, None, None);
        store.save_or_vanish(&empty, now);
        assert!(store.rows_for("g1", |_| "Hermes".into(), now).is_empty());

        // Non-empty draft with project persists and transitions cleanly without second create
        let mut draft = LocalDraft::new(
            "d1".into(),
            "g1".into(),
            Some("marketing".into()),
            Some("proj-1".into()),
            Some("Nimbus".into()),
            Some("/srv/nimbus".into()),
        );
        draft.text = "Ship launch post".into();
        draft.attachments.push(PathBuf::from("/tmp/hero.png"));
        store.save_or_vanish(&draft, now);
        let rows = store.rows_for("g1", |p| p.to_owned(), now);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "New chat · draft");
        assert_eq!(rows[0].subtitle, "marketing / Nimbus · on this device");

        let plan1 = draft.retry_plan().unwrap();
        assert!(plan1.needs_create);
        assert!(plan1.needs_upload);
        assert!(draft.create_options().request_id.is_some());

        draft.apply(DraftEvent::SendRequested {
            has_attachments: true,
        });
        assert!(draft.is_sending());
        assert!(draft.retry_plan().is_none(), "double send must be a no-op");

        draft.apply(DraftEvent::SessionCreated {
            session_id: "sess-1".into(),
            has_attachments: true,
        });
        draft.apply(DraftEvent::AttachmentsUploaded);
        draft.apply(DraftEvent::StepFailed {
            message: "timeout".into(),
        });

        let plan2 = draft.retry_plan().unwrap();
        assert!(!plan2.needs_create);
        assert!(!plan2.needs_upload);
        assert_eq!(plan2.existing_session_id.as_deref(), Some("sess-1"));

        // Expires after 7 days
        assert!(store
            .rows_for("g1", |p| p.to_owned(), now + DRAFT_TTL_SECS)
            .is_empty());
    }

    #[test]
    fn background_send_survives_restart_and_resume_failure_without_losing_files() {
        let path = std::env::temp_dir().join(format!("{}.json", next_request_id()));
        let mut store = DraftStore::load(Some(path.clone()), now_secs());
        let mut draft = LocalDraft::new("d".into(), "gw".into(), None, None, None, None);
        draft.text = "before create".into();
        draft.set_attachments(&["a.pdf".into()]);
        draft.apply(DraftEvent::SendRequested { has_attachments: true });
        assert!(store.save_or_vanish(&draft, now_secs()));
        assert!(store.get("d").unwrap().retry_plan().is_none());
        let cold = DraftStore::load(Some(path.clone()), now_secs());
        let restored = cold.get("d").unwrap();
        assert_eq!(restored.create_request_id, draft.create_request_id);
        assert_eq!(restored.text, draft.text);
        assert_eq!(restored.attachments, draft.attachments);

        store.update_send("d", |d| d.apply(DraftEvent::SessionCreated {
            session_id: "s".into(), has_attachments: true,
        })).unwrap();
        let mut store = DraftStore::load(Some(path.clone()), now_secs());
        let failed = store.update_send("d", |d| {
            d.apply(DraftEvent::RetryRequested { has_attachments: true });
            d.apply(DraftEvent::StepFailed { message: "resume failed".into() });
        }).unwrap();
        let plan = failed.retry_plan().unwrap();
        assert_eq!(plan.existing_session_id.as_deref(), Some("s"));
        assert!(plan.needs_upload);
        store.remove("d");
        assert!(store.update_send("d", |_| panic!("discarded")).is_none());
    }

    #[test]
    fn submit_retry_rebuilds_text_and_invalidates_changed_or_legacy_batches() {
        let mut draft = LocalDraft::default();
        draft.created_session_id = Some("s".into());
        draft.failed_step = Some("submit".into());
        draft.attachments = vec!["a".into()];
        draft.uploaded_batch = Some(UploadedDraftBatch {
            references: Some(vec!["ref".into()]), files: vec![], notes: vec![],
        });
        draft.restore_phase_from_disk();
        draft.set_attachments(&["a".into()]);
        let batch = draft.uploaded_batch.as_ref().unwrap();
        assert_eq!(draft_resume_step(true, true, None), DraftSendStep::Upload);
        assert_eq!(draft_resume_step(true, false, None), DraftSendStep::Upload);
        assert_eq!(draft_resume_step(true, false, Some(batch)), DraftSendStep::Submit);
        assert_eq!(draft_resume_step(false, false, None), DraftSendStep::Submit);
        assert_eq!(batch.prompt("edited").unwrap(), "ref\n\nedited");
        assert_eq!(batch.prompt("").unwrap(), "ref");
        assert!(!draft.retry_plan().unwrap().needs_upload);
        for paths in [vec!["a".into(), "b".into()], vec!["b".into()], vec![]] {
            let mut edited = draft.clone();
            edited.set_attachments(&paths);
            assert!(edited.uploaded_batch.is_none());
            let plan = edited.retry_plan().unwrap();
            assert!(!plan.needs_create);
            assert_eq!(plan.needs_upload, !paths.is_empty());
        }
        let legacy = r#"{"text":"stale","files":[],"notes":[]}"#;
        draft.uploaded_batch = Some(serde_json::from_str(legacy).unwrap());
        draft.set_attachments(&["a".into()]);
        assert!(draft.retry_plan().unwrap().needs_upload);
    }

    #[test]
    fn restart_after_create_resumes_without_second_create_and_skips_reupload() {
        let now = 1_700_000_000u64;
        let tmp = std::env::temp_dir().join(format!("hermes-draft-restart-{}.json", next_request_id()));
        let mut store = DraftStore::load(Some(tmp.clone()), now);

        let mut draft = LocalDraft::new("d-restart".into(), "g1".into(), None, None, None, None);
        let req_id = draft.create_request_id.clone();
        draft.text = "Survive restart".into();
        draft.attachments.push(PathBuf::from("/tmp/a.png"));
        draft.apply(DraftEvent::SendRequested {
            has_attachments: true,
        });
        draft.apply(DraftEvent::SessionCreated {
            session_id: "sess-persisted".into(),
            has_attachments: true,
        });
        draft.uploaded_batch = Some(UploadedDraftBatch {
            references: Some(vec!["file reference".into()]),
            files: vec![UploadedAttachmentRow {
                path: "/srv/a.png".into(),
                mime: "image/png".into(),
            }],
            notes: Vec::new(),
        });
        draft.apply(DraftEvent::AttachmentsUploaded);
        store.save_or_vanish(&draft, now);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "draft file must be 0600");
        }

        // Cold restart: reload from disk
        let reloaded = DraftStore::load(Some(tmp.clone()), now + 5);
        let restored = reloaded.get("d-restart").expect("draft must survive restart");
        assert_eq!(restored.create_request_id, req_id);
        assert_eq!(restored.created_session_id.as_deref(), Some("sess-persisted"));
        let plan = restored.retry_plan().expect("restored draft must be retryable");
        assert!(!plan.needs_create, "must never call session.create a second time");
        assert!(!plan.needs_upload, "must not re-upload already uploaded attachments");
        assert_eq!(plan.existing_session_id.as_deref(), Some("sess-persisted"));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn remove_gateway_and_keep_gateways_purge_drafts() {
        let now = 1_700_000_000u64;
        let mut store = DraftStore::in_memory();

        let mut d1 = LocalDraft::new("d1".into(), "g1".into(), None, None, None, None);
        d1.text = "one".into();
        let mut d2 = LocalDraft::new("d2".into(), "g2".into(), None, None, None, None);
        d2.text = "two".into();
        assert_ne!(d1.create_request_id, d2.create_request_id);
        store.save_or_vanish(&d1, now);
        store.save_or_vanish(&d2, now);

        store.remove_gateway("g1");
        assert!(store.rows_for("g1", |_| "Hermes".into(), now).is_empty());
        assert_eq!(store.rows_for("g2", |_| "Hermes".into(), now).len(), 1);

        store.keep_gateways(std::iter::empty::<&str>());
        assert!(store.rows_for("g2", |_| "Hermes".into(), now).is_empty());
    }

    #[test]
    fn share_picker_project_page_navigation_and_filtering() {
        let projects = vec![
            ProjectNode {
                id: "p1".into(),
                label: "Nimbus".into(),
                path: Some("/srv/nimbus".into()),
                color: None,
                icon: None,
                is_auto: false,
                is_no_project: false,
                session_count: 1,
                last_active: Some(500),
                session_ids: vec!["s1".into()],
            },
            ProjectNode {
                id: "p2".into(),
                label: "Hermes".into(),
                path: Some("/srv/hermes".into()),
                color: None,
                icon: None,
                is_auto: false,
                is_no_project: false,
                session_count: 0,
                last_active: Some(200),
                session_ids: vec![],
            },
        ];
        let sessions = vec![SessionSummary {
            session_id: "s1".into(),
            profile: "default".into(),
            title: Some("Landing page".into()),
            updated_at: Some(500),
            started_at: Some(400),
            message_count: 2,
            running: false,
            preview: None,
            model: None,
            source: None,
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
        }];
        let list = desktop_share_destinations(sessions.clone(), vec![], projects.clone(), "".into());
        assert_eq!(list.projects.len(), 2);
        assert_eq!(list.recent[0].project_name.as_deref(), Some("Nimbus"));

        let mut page = SharePickerPage::Root;
        page.open_project(list.projects[0].clone());
        assert!(matches!(page, SharePickerPage::Project(ref p) if p.project_id == "p1"));
        let chats = desktop_share_project_chats(projects[0].clone(), sessions, vec![], "".into());
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].session_id, "s1");

        page.back();
        assert_eq!(page, SharePickerPage::Root);
    }
}
