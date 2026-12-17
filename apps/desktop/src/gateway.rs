use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use hermes_core::{
    BotRoster, GatewayConfig, GatewayListener, HermesClient, HermesError, MultiGatewayManager,
    P2pRedeemListener, P2pRedeemOutcome, P2pRedeemStage, ProfileDetails, ProjectRead,
    RoutineAction, RoutineList, bot_kickoff_text,
    kanban::{KanbanBoard, KanbanBoardInfo, KanbanNeedsScan, KanbanTaskDetail},
    models::{
        CommandEntry, ConnectionStatus, CreateSessionOptions, ModelOptions, ProfileSessions,
        ProjectInfo, ProjectSessionsRead, ProjectTree, SessionEvent, SessionSearchHit,
        SessionSnapshot, SessionSummary, TopicName,
    },
    p2p::P2pDialErrorKind,
    reconnect_backoff_delay_ms,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use zeroize::Zeroizing;

use crate::{
    approval::Choice,
    attachments, background_work,
    bots::{self, BotWork},
    chat_tools::{self, ChatDone, ChatWork},
    clarify::Answer,
    composing::{self, ComposeDone, ComposeWork},
    connect_state::{
        CancelEffect, ConnectCoordinator, ConnectFinishAction, RetryCancelEffect,
        RetryConnectDecision, RetrySshDecision,
    },
    gateway_auth,
    group_drafts::{GroupJournalLocks, GroupRoomKey, RoomJournalAccess, drop_send_matching},
    groups::{self, GroupUpdate, GroupWork},
    kanban_model::{KanbanError, KanbanWriteOp, KanbanWriteOutcome, KanbanWriteRequest},
    p2p::{self, pairing},
    settings::{RegistryWork, backend as preferences, gateways},
    slash,
    ssh::{self, Tunnel},
    workspace,
};

/// A change to one chat, made from the chat header or the archived list.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEdit {
    Rename(String),
    Pin(bool),
    Archive(bool),
    Delete,
    /// Move the chat into a folder on the gateway host (a project's root).
    Move(String),
}

/// A change to one of a profile's projects.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectEdit {
    Create {
        name: String,
        folder: Option<String>,
        make_active: bool,
    },
    Rename {
        id: String,
        name: String,
    },
    AddFolder {
        id: String,
        path: String,
    },
    RemoveFolder {
        id: String,
        path: String,
    },
    MakePrimary {
        id: String,
        path: String,
    },
    Archive {
        id: String,
        archived: bool,
    },
    Delete {
        id: String,
    },
    SetActive(Option<String>),
}

/// A profile's project tree and its stored projects (archived ones included).
#[derive(Clone, Debug)]
pub struct Projects {
    pub tree: ProjectTree,
    pub stored: Vec<ProjectInfo>,
}

impl SessionEdit {
    /// The chat leaves the sidebar's live lists.
    pub fn removes(&self) -> bool {
        matches!(self, Self::Archive(true) | Self::Delete)
    }
}

/// Failure classification for an `angelos-preview://` scheme file read.
#[derive(Clone, Debug)]
pub enum PreviewReadError {
    NotFound(String),
    Forbidden(String),
    TooLarge(String),
    Unavailable(String),
    Other(String),
}

impl PreviewReadError {
    pub fn status_code(&self) -> isize {
        match self {
            Self::NotFound(_) => 404,
            Self::Forbidden(_) => 403,
            Self::TooLarge(_) => 413,
            Self::Unavailable(_) => 503,
            Self::Other(_) => 500,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::NotFound(m)
            | Self::Forbidden(m)
            | Self::TooLarge(m)
            | Self::Unavailable(m)
            | Self::Other(m) => m,
        }
    }

    /// Generic HTTP response body sent back to WebKit/page JS (never exposes gateway host paths).
    pub fn http_body(&self) -> &'static [u8] {
        match self {
            Self::NotFound(_) => b"Not Found",
            Self::Forbidden(_) => b"Forbidden",
            Self::TooLarge(_) => b"Payload Too Large",
            Self::Unavailable(_) => b"Service Unavailable",
            Self::Other(_) => b"Internal Server Error",
        }
    }
}

/// Failure classification for a Preview `/api/fs/stat` poll.
#[derive(Clone, Debug)]
pub struct PreviewStatError {
    pub unsupported_route: bool,
}

pub type PreviewReadDone =
    Box<dyn FnOnce(Result<hermes_core::FsImage, PreviewReadError>) + Send>;

pub enum Request {
    Edit {
        id: String,
        profile: String,
        edit: SessionEdit,
    },
    Projects(Vec<String>),
    /// One project's own chats (`projects.project_sessions`): the read the core's list rules
    /// named (`hermes_core::project_list_*`).
    ProjectSessions {
        gateway: String,
        profile: String,
        project: String,
        read: ProjectRead,
    },
    EditProject {
        profile: String,
        edit: ProjectEdit,
    },
    NewIn {
        profile: String,
        cwd: String,
    },
    Archived(Vec<String>),
    TopicNames(Vec<String>),
    /// Save a Telegram forum topic's name in the profile's Hermes settings.
    RenameTopic {
        profile: String,
        chat_id: String,
        thread_id: String,
        name: String,
    },
    Group {
        gateway: String,
        work: GroupWork,
    },
    /// Barrier processed inline by the gateway worker loop (used on app quit to ensure an
    /// already-queued inline `GroupWork::DropSend` has landed on disk before exit).
    FlushGroupDrop(tokio::sync::oneshot::Sender<()>),
    Chat {
        id: String,
        profile: String,
        work: ChatWork,
    },
    Compose {
        gateway: String,
        id: String,
        profile: String,
        work: ComposeWork,
    },
    Bots,
    BotDetails(String),
    /// The models a bot can use: its own profile's list, or the gateway default's.
    BotModels(Option<String>),
    Routines(String),
    RoutineAction {
        name: String,
        job: String,
        action: RoutineAction,
    },
    Bot(BotWork),
    /// Resolve a share destination without changing focus or sending an introduction.
    ResolveShareBot {
        gateway: String,
        profile: String,
        reply: tokio::sync::oneshot::Sender<Option<hermes_core::BotChatOpen>>,
    },
    /// Open a bot's one chat, making it when it has none.
    OpenBot {
        name: String,
        canonical: Option<String>,
    },
    Workspace {
        id: u64,
        target: workspace::Target,
        work: workspace::Work,
    },
    /// A live chat's background processes and subagents: a read or a confirmed action
    /// (`background_work`). The answer comes back for the chat, with `id`.
    Background {
        gateway: String,
        session: String,
        profile: String,
        id: u64,
        work: background_work::Work,
    },
    Search {
        id: u64,
        gateway: String,
        profiles: Vec<String>,
        query: String,
    },
    Registry { id: u64, work: RegistryWork },
    PasswordAuth { id: u64, work: AuthWork },
    /// Pair with a P2P gateway using an opaque `P2pInviteSecret` parsed by core (never revealing
    /// the bearer secret string in app code, logs, or UI state).
    PairP2p {
        id: u64,
        secret: Arc<hermes_core::P2pInviteSecret>,
        name: Option<String>,
        operator: String,
        make_active: bool,
    },
    /// Persist per-gateway pause/resume through core's dedicated setter (D1), disconnecting cleanly
    /// on pause and clearing any SSH tunnel / retry loop.
    SetPaused {
        id: String,
        paused: bool,
        foreground: bool,
    },
    /// How long a P2P gateway takes to answer, through the worklet, apart from the app's socket.
    ProbeP2p(String),
    /// Gather a sanitized plain-text P2P diagnostics report for a gateway.
    P2pDiagnostics(String),
    /// Gather a sanitized plain-text P2P debug log covering all gateways for saving/sharing.
    P2pDebugLog(String),
    /// Settings ▸ Bot relay: turn the core's relay between gateways on or off.
    SetBotRelay(bool),
    /// Settings ▸ Bot relay: what the relay is doing now.
    BotRelayStatus,
    Settings {
        id: u64,
        target: preferences::Target,
        page: preferences::Page,
        work: preferences::Work,
    },
    /// Show a gateway, connecting it first if it is not connected. `force` reconnects it.
    Connect {
        id: String,
        force: bool,
    },
    /// The window switched to an already-connected gateway: keep worker routing in sync.
    ShowGateway(String),
    /// The window shows a chat it already holds: later chat requests act on it.
    Focus {
        gateway: String,
        id: String,
        profile: String,
    },
    /// Stop following a chat the window no longer keeps.
    Release {
        gateway: String,
        id: String,
    },
    /// Re-read a connected gateway's chat lists without disturbing the window.
    Sync(String),
    Refresh,
    Open {
        gateway: String,
        id: String,
        profile: String,
    },
    New(Option<String>),
    /// First send of a local draft: `create_session` (skipped if `existing_session_id` is `Some`),
    /// then upload attachments, then `submit_prompt`.
    SendDraft {
        draft_id: String,
        gateway: String,
        profile: String,
        options: CreateSessionOptions,
        existing_session_id: Option<String>,
        needs_upload: bool,
        cached_prepared: Option<crate::draft_store::UploadedDraftBatch>,
        text: String,
        files: Vec<PathBuf>,
    },
    AdoptSession {
        session_id: String,
        profile: String,
    },
    Send {
        gateway: String,
        id: String,
        profile: String,
        attempt: u64,
        text: String,
        files: Vec<PathBuf>,
        /// The chat came from a messaging platform: PDFs go as page pictures.
        messaging: bool,
    },
    /// Abort pre-submit attachment staging for an attempt that was cut off before `PromptReady`.
    CancelSend {
        gateway: String,
        id: String,
        attempt: u64,
    },
    Download {
        gateway: String,
        id: String,
        profile: String,
        path: String,
        destination: String,
    },
    /// A picture or video a message carries, fetched into the media folder (`media.rs`).
    Media {
        key: crate::media::MediaKey,
        id: Option<String>,
        profile: Option<String>,
        kind: hermes_core::MessageFileKind,
    },
    AnswerApproval {
        gateway: String,
        id: String,
        row: usize,
        target: crate::approval::Target,
        choice: Choice,
    },
    AnswerClarify {
        gateway: String,
        id: String,
        row: usize,
        prompt_id: String,
        answer: Answer,
    },
    AnswerSecure {
        gateway: String,
        session: String,
        row: usize,
        id: String,
        sudo: bool,
        value: Zeroizing<String>,
    },
    Slash {
        gateway: String,
        id: String,
        profile: String,
        command: String,
        running: bool,
    },
    ConfirmModel {
        gateway: String,
        id: String,
        profile: String,
        model: String,
        provider: Option<String>,
    },
    Stop {
        gateway: String,
        id: String,
        profile: String,
    },
    /// Confined gateway file read for an `angelos-preview://` scheme task. Independent of the
    /// rail's `busy` flag, capped by a per-tab semaphore, and cancelled if `cancel` fires.
    PreviewRead {
        gateway: String,
        profile: String,
        session: String,
        root: String,
        path: String,
        semaphore: Arc<tokio::sync::Semaphore>,
        cancel: tokio::sync::oneshot::Receiver<()>,
        done: PreviewReadDone,
    },
    /// Lightweight `/api/fs/stat` poll for the visible file Preview tab.
    PreviewStat {
        gateway: String,
        profile: String,
        session: String,
        root: String,
        path: String,
        reply: tokio::sync::oneshot::Sender<Result<hermes_core::FsStat, PreviewStatError>>,
    },
    /// Acquire a P2P loopback preview forward lease (runs pre-flight before binding).
    ForwardPreview {
        gateway: String,
        remote_port: u16,
        reply: tokio::sync::oneshot::Sender<Result<hermes_core::SshPreview, String>>,
    },
    /// Release a previously acquired preview forward lease.
    ReleasePreview {
        gateway: String,
        lease: hermes_core::SshPreview,
    },
    /// Probe whether `gateway` offers the Kanban plugin and list its non-archived boards.
    KanbanProbe { gateway: String, generation: u64 },
    /// Read one Kanban board's eight columns (`board: None` reads the gateway's current board).
    KanbanBoard { gateway: String, board: Option<String>, generation: u64 },
    /// Read one Kanban task's detail drawer (body, links, comments, runs, attachments).
    KanbanTask { gateway: String, task_id: String, board: Option<String>, generation: u64 },
    /// Execute a Kanban K2–K3 write (create, comment, unblock, approve, reply/request changes, reassign, reclaim, specify, decompose, dispatch, delete).
    KanbanWrite(Box<KanbanWriteRequest>),
    /// Read-only K3 needs-you scan on any connected, unpaused, REST gateway (D4, M4).
    KanbanNeedsYou { gateway: String, prior_boards: Vec<String>, generation: u64 },
}

pub enum Update {
    /// The outcome of a request made for one chat (`(gateway, session)`).
    For((String, String), Box<Update>),
    Synced(String, Result<Vec<ProfileSessions>, String>),
    /// The gateway said its lists moved (`sessions.changed`, `projects.changed`, …).
    Changed(String),
    Edited {
        id: String,
        edit: SessionEdit,
        result: Result<Option<String>, String>,
    },
    Projects(String, Vec<(String, Result<Projects, String>)>),
    /// The answer to the read of `generation` of a project's own chats.
    ProjectSessions {
        gateway: String,
        profile: String,
        project: String,
        generation: u64,
        result: Result<ProjectSessionsRead, String>,
    },
    ProjectEdited(Result<String, String>),
    /// A project's folders changed: mark its loaded chat list stale and refresh it if shown.
    ProjectFoldersChanged {
        gateway: String,
        profile: String,
        project: String,
    },
    Group(String, Box<GroupUpdate>),
    Chat(String, String, Box<Result<ChatDone, String>>),
    Composed(Box<ComposeDone>),
    Bots(String, Result<BotRoster, String>),
    BotDetails(String, String, Result<ProfileDetails, String>),
    /// A notice, and the gateway's question when a model needs confirming.
    BotDone(Result<(String, Option<String>), String>),
    BotModels(String, Result<ModelOptions, String>),
    Routines(String, String, Result<RoutineList, String>),
    RoutineDone(Result<(), String>),
    Archived(String, Result<Vec<SessionSummary>, String>),
    TopicNames(String, HashMap<String, Vec<TopicName>>),
    TopicRenamed {
        gateway: String,
        profile: String,
        name: String,
        result: Result<Vec<TopicName>, String>,
    },
    Workspace {
        id: u64,
        result: Result<workspace::Data, String>,
    },
    /// The answer to the chat's `Request::Background` `id` (inside `For`).
    Background {
        id: u64,
        result: Result<background_work::Done, String>,
    },
    Search {
        id: u64,
        result: Result<Vec<SessionSearchHit>, String>,
    },
    Registry {
        id: u64,
        result: Result<String, String>,
    },
    RegistryChanged(Vec<GatewayConfig>),
    PausedChanged {
        id: String,
        paused: bool,
        foreground: bool,
    },
    PausedFailed(String),
    P2p(P2pUpdate),
    /// What the bot relay is doing (`HermesClient::bot_relay_status`).
    BotRelay(hermes_core::BotRelayStatus),
    P2pSuspended,
    P2pResumed,
    DraftCreated {
        draft_id: String,
        gateway: String,
        session_id: String,
    },
    DraftAttachmentsUploaded {
        draft_id: String,
        references: Vec<String>,
        files: Vec<hermes_core::PromptAttachment>,
        notes: Vec<String>,
    },
    DraftPromoted {
        draft_id: String,
        gateway: String,
        snapshot: Box<SessionSnapshot>,
        text: String,
        attachments: Vec<PathBuf>,
    },
    DraftFailed {
        draft_id: String,
        step: hermes_core::design::DraftSendStep,
        session_id: Option<String>,
        message: String,
    },
    Settings {
        id: u64,
        result: Result<Box<preferences::Data>, String>,
    },
    Gateways(Vec<GatewayConfig>),
    /// Runtime-discovered gateway API / local SSH tunnel ports reserved from Preview web tabs.
    ReservedPreviewPorts(Vec<u16>),
    /// Live forwarding policy fetched from a connected P2P gateway (`/_hermes-p2p/v1/forward/policy`).
    P2pForwardPolicy {
        gateway: String,
        policy: Option<hermes_core::P2pForwardPolicy>,
    },
    Connection(String, ConnectionStatus),
    /// A gateway is shown and connected; `fresh` when this made a new connection.
    Connected {
        gateway: String,
        fresh: bool,
    },
    Commands(String, Vec<(String, String)>),
    SlashFinished(Result<slash::Outcome, String>),
    Sidebar {
        gateway: String,
        manual: bool,
        result: Result<Vec<ProfileSessions>, String>,
    },
    Opened(String, Box<SessionSnapshot>),
    Event(String, String, SessionEvent),
    PromptReady {
        attempt: u64,
        notes: Vec<String>,
    },
    Downloaded(Result<(), String>),
    Media(
        crate::media::MediaKey,
        Result<crate::media::Preview, String>,
    ),
    Submitted {
        attempt: u64,
        result: Result<(), crate::chat_submit::SubmitError>,
    },
    ApprovalAnswered {
        row: usize,
        target: crate::approval::Target,
        choice: Choice,
        result: Result<String, HermesError>,
    },
    ClarifyAnswered {
        row: usize,
        answer: Answer,
        result: Result<(), String>,
    },
    SecureAnswered {
        row: usize,
        result: Result<(), String>,
    },
    Stopped(Result<(), String>),
    KanbanProbed { gateway: String, generation: u64, result: Result<Option<Vec<KanbanBoardInfo>>, KanbanError> },
    KanbanBoard { gateway: String, board: Option<String>, generation: u64, result: Result<Option<KanbanBoard>, KanbanError> },
    KanbanTask { gateway: String, task_id: String, generation: u64, result: Result<Box<KanbanTaskDetail>, KanbanError> },
    KanbanWritten { request: Box<KanbanWriteRequest>, result: Result<KanbanWriteOutcome, KanbanError> },
    KanbanNeedsYou { gateway: String, generation: u64, result: Result<Option<KanbanNeedsScan>, KanbanError> },
    PasswordAuth { id: u64, result: Result<AuthOutcome, String> },
    Failed(String),
}

pub enum AuthWork {
    SignIn { draft: Box<gateways::Draft>, username: String, password: Zeroizing<String> },
    SignOut(String),
}

pub enum AuthOutcome { SignedIn(Box<GatewayConfig>), SignedOut }

/// What pairing and probing P2P gateways tell Settings.
pub enum P2pUpdate {
    /// How far pairing attempt `id` got.
    Stage { id: u64, stage: P2pRedeemStage },
    Paired {
        id: u64,
        make_active: bool,
        result: Result<P2pRedeemOutcome, String>,
    },
    Probed {
        gateway: String,
        result: Result<u64, String>,
    },
    Diagnostics {
        report: String,
    },
    DebugLog {
        report: String,
    },
}

/// Pairing's progress, for the Settings form.
struct PairingStages {
    id: u64,
    updates: UnboundedSender<Update>,
}

impl P2pRedeemListener for PairingStages {
    fn on_stage(&self, stage: P2pRedeemStage) {
        let _ = self
            .updates
            .send(Update::P2p(P2pUpdate::Stage { id: self.id, stage }));
    }
}

struct Listener {
    updates: UnboundedSender<Update>,
    connected_tx: UnboundedSender<String>,
    manager: Arc<MultiGatewayManager>,
}

impl GatewayListener for Listener {
    fn on_connection_state(&self, gateway: String, status: ConnectionStatus) {
        let connected = status == ConnectionStatus::Connected;
        if matches!(status, ConnectionStatus::Failed { .. })
            && self.manager.get_gateway(gateway.clone()).is_some_and(|c| c.credential_is_password())
        {
            let _ = self.updates.send(Update::RegistryChanged(gateways::summaries(&self.manager)));
        }
        let _ = self.updates.send(Update::Connection(gateway.clone(), status));
        if connected {
            let _ = self.connected_tx.send(gateway.clone());
            // Core clears `p2p_pending` immediately before firing `Connected` (N5), and a
            // previously unreadable Keychain can now be readable for a password gateway; push a
            // fresh registry snapshot so Settings drops Pending or unreadable-storage state.
            if self
                .manager
                .get_gateway(gateway)
                .is_some_and(|config| config.is_p2p() || config.credential_is_password())
            {
                let _ = self
                    .updates
                    .send(Update::RegistryChanged(gateways::summaries(&self.manager)));
            }
        }
    }

    fn on_session_event(&self, gateway: String, session: String, event: SessionEvent) {
        let _ = self.updates.send(Update::Event(gateway, session, event));
    }

    fn on_gateway_event(&self, gateway: String, kind: String, payload: String) {
        if matches!(
            kind.as_str(),
            "sessions.changed" | "projects.changed" | "cron.changed" | "platforms.changed"
        ) {
            let _ = self.updates.send(Update::Changed(gateway));
        } else if kind == "groups.changed" {
            let rooms = groups::changed_rooms(&payload);
            let _ = self.updates.send(Update::Group(
                gateway,
                Box::new(GroupUpdate::Changed(rooms)),
            ));
        }
    }
}

pub fn start(directory: PathBuf) -> (UnboundedSender<Request>, UnboundedReceiver<Update>) {
    let (requests, inbox) = mpsc::unbounded_channel();
    let (updates, outbox) = mpsc::unbounded_channel();
    let worker_updates = updates.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("hermes-core".into())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(error_message)
                .and_then(|runtime| runtime.block_on(run(directory, inbox, &worker_updates)));
            if let Err(error) = result {
                let _ = worker_updates.send(Update::Failed(error));
            }
        })
    {
        let _ = updates.send(Update::Failed(error.to_string()));
    }
    (requests, outbox)
}

async fn run(
    directory: PathBuf,
    mut inbox: UnboundedReceiver<Request>,
    updates: &UnboundedSender<Update>,
) -> Result<(), String> {
    let directory = directory
        .into_os_string()
        .into_string()
        .map_err(|_| "Invalid gateway directory".to_owned())?;
    // Use the existing macOS registry format while users move from the Swift build. P2P device
    // keys go to the Keychain; gateway tokens stay where they were.
    let manager = p2p::manager(directory).map_err(error_message)?;
    let client = HermesClient::new(manager.clone());
    let (connected_tx, mut connected_rx) = mpsc::unbounded_channel();
    client.set_listener(Box::new(Listener {
        updates: updates.clone(),
        connected_tx,
        manager: manager.clone(),
    }));
    let lifecycle_updates = updates.clone();
    p2p::attach(&client, move |event| {
        let update = match event {
            p2p::lifecycle::LifecycleEvent::Suspended => Update::P2pSuspended,
            p2p::lifecycle::LifecycleEvent::Resumed => Update::P2pResumed,
        };
        let _ = lifecycle_updates.send(update);
    });
    let initial_gateways = gateways::summaries(&manager);
    sync_gateway_flags(&initial_gateways);
    let _ = updates.send(Update::Gateways(initial_gateways));
    let (connect_tx, mut connects) = mpsc::unbounded_channel();
    let (dialled_tx, mut dials) = mpsc::unbounded_channel();
    let mut worker = Worker {
        client,
        manager,
        gateway: None,
        session: None,
        tunnels: HashMap::new(),
        commands: Arc::new(std::sync::Mutex::new(HashMap::new())),
        fence: Default::default(),
        roster: None,
        retries: HashMap::new(),
        connects: ConnectCoordinator::default(),
        connect_aborts: HashMap::new(),
        retry_aborts: HashMap::new(),
        group_journal_locks: GroupJournalLocks::default(),
        group_read_locks: GroupJournalLocks::default(),
        send_cancels: crate::chat_submit::SendCancelRegistry::default(),
        connect_tx,
        dialled_tx,
    };
    let mut watch = tokio::time::interval(Duration::from_secs(1));
    watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = updates.closed() => break,
            request = inbox.recv() => {
                let Some(request) = request else { break };
                tokio::select! {
                    _ = updates.closed() => break,
                    result = worker.handle(request, updates) => {
                        if let Err(error) = result {
                            let _ = updates.send(Update::Failed(error));
                        }
                    }
                }
            }
            Some(outcome) = connects.recv() => worker.connect_finished(outcome, updates),
            Some(id) = connected_rx.recv() => worker.on_core_connected(id, updates),
            _ = watch.tick() => worker.watch_tunnels(updates),
            Some(event) = dials.recv() => worker.redialled(event, updates),
        }
    }
    for (_, handle) in worker.connect_aborts.drain() {
        handle.abort();
    }
    for (_, handle) in worker.retry_aborts.drain() {
        handle.abort();
    }
    worker.send_cancels.cancel_all();
    sync_gateway_flags(&[]);
    worker.client.disconnect_all();
    worker.client.shutdown_p2p();
    Ok(())
}

fn sync_gateway_flags(gateways: &[GatewayConfig]) {
    p2p::set_has_p2p_gateways(pairing::has_active_p2p_gateways(gateways));
    crate::notifications::sync_paused_gateways(gateways);
}

struct Worker {
    client: Arc<HermesClient>,
    manager: Arc<MultiGatewayManager>,
    gateway: Option<String>,
    session: Option<(String, String)>,
    /// One SSH tunnel per connected SSH gateway.
    tunnels: HashMap<String, Tunnel>,
    /// SSH gateways whose tunnel died, waiting to log in again.
    retries: HashMap<String, Retry>,
    commands: Arc<std::sync::Mutex<HashMap<String, Vec<CommandEntry>>>>,
    /// Setting changes from the composer wait their turn.
    fence: composing::Fence,
    roster: Option<BotRoster>,
    /// Per-gateway generation ownership so slow connects and SSH retries never block other
    /// gateways, leave cancelled gateways stuck at `Connecting`, or supersede newer attempts.
    connects: ConnectCoordinator,
    connect_aborts: HashMap<String, tokio::task::AbortHandle>,
    retry_aborts: HashMap<String, tokio::task::AbortHandle>,
    /// Per-room locks serializing overlapping `GroupWork::Send` requests for the same room.
    group_journal_locks: GroupJournalLocks,
    /// Per-room locks serializing `GroupWork::Open` / `GroupWork::Read` calls against core's
    /// cursor so a delayed `Open` and a subsequent `Read` never reorder on the wire.
    group_read_locks: GroupJournalLocks,
    /// Cancellable pre-submit staging tasks for normal-chat sends.
    send_cancels: crate::chat_submit::SendCancelRegistry,
    connect_tx: UnboundedSender<ConnectOutcome>,
    dialled_tx: UnboundedSender<Dialled>,
}

struct ConnectFailure {
    message: String,
    p2p_kind: Option<P2pDialErrorKind>,
}

impl ConnectFailure {
    fn from_core(error: HermesError) -> Self {
        let p2p_kind = match &error {
            HermesError::P2p { kind, .. } => Some(*kind),
            _ => None,
        };
        Self {
            message: error_message(error),
            p2p_kind,
        }
    }

    fn plain(message: String) -> Self {
        Self {
            message,
            p2p_kind: None,
        }
    }
}

struct ConnectOutcome {
    generation: u64,
    id: String,
    fresh: bool,
    is_p2p: bool,
    result: Result<Option<Tunnel>, ConnectFailure>,
}

/// The core redials a dropped socket itself, but not a tunnel's ssh: that is ours to restart.
struct Retry {
    due: Instant,
    message: String,
}

enum Dialled {
    SshDone {
        id: String,
        generation: u64,
        result: Result<Tunnel, ssh::Failure>,
    },
    TunnelConnected {
        id: String,
        generation: u64,
        result: Result<Tunnel, String>,
    },
}

impl Worker {
    fn apply_cancel(&mut self, effect: CancelEffect) {
        if let Some(prev) = effect.cancel_gateway {
            if let Some(handle) = self.connect_aborts.remove(&prev) {
                handle.abort();
            }
            self.client.disconnect(prev);
        }
    }

    fn apply_retry_cancel(&mut self, id: &str, effect: RetryCancelEffect) {
        self.retries.remove(id);
        if let Some(handle) = self.retry_aborts.remove(id) {
            handle.abort();
        }
        if effect.disconnect_core {
            self.client.disconnect(id.to_owned());
        }
    }

    fn is_paused(&self, id: &str) -> bool {
        self.manager
            .get_gateway(id.to_owned())
            .is_some_and(|config| config.paused)
    }

    fn is_signed_out_password(&self, id: &str) -> bool {
        self.manager.get_gateway(id.to_owned()).is_some_and(|c| gateway_auth::is_password_signed_out(&c))
    }

    fn is_live(&mut self, id: &str) -> bool {
        let live = matches!(
            self.client.connection_status(id.to_owned()),
            ConnectionStatus::Connected
                | ConnectionStatus::Connecting
                | ConnectionStatus::Reconnecting { .. }
        );
        // An SSH socket still redialling through a dead tunnel is not live.
        let cut = self
            .manager
            .get_gateway(id.to_owned())
            .is_some_and(|config| config.is_ssh())
            && !self.tunnels.get_mut(id).is_some_and(|t| !t.is_dead());
        live && !cut
    }

    fn spawn_connect(&mut self, id: String, generation: u64) -> Result<(), String> {
        if let Some(handle) = self.connect_aborts.remove(&id) {
            handle.abort();
        }
        self.client.disconnect(id.clone());
        self.tunnels.remove(&id);
        let config = self
            .manager
            .get_gateway(id.clone())
            .ok_or("Gateway is missing from the registry")?;
        let is_p2p = config.is_p2p();
        let (client, connect_tx, gw_id) = (self.client.clone(), self.connect_tx.clone(), id.clone());
        let task = tokio::spawn(async move {
            let result = if config.is_ssh() {
                match ssh::connect(&config).await {
                    Ok(tunnel) => client
                        .connect_tunneled(gw_id.clone(), tunnel.api_port, tunnel.control_port)
                        .await
                        .map(|()| Some(tunnel))
                        .map_err(ConnectFailure::from_core),
                    Err(failure) => Err(ConnectFailure::plain(failure.message)),
                }
            } else {
                // A first dial that times out keeps trying instead of stopping at the error:
                // nothing else on the Mac would dial it again.
                client
                    .connect_retrying(gw_id.clone())
                    .await
                    .map(|()| None)
                    .map_err(ConnectFailure::from_core)
            };
            let _ = connect_tx.send(ConnectOutcome {
                generation,
                id: gw_id,
                fresh: true,
                is_p2p,
                result,
            });
        });
        self.connect_aborts.insert(id, task.abort_handle());
        Ok(())
    }

    fn watch_tunnels(&mut self, updates: &UnboundedSender<Update>) {
        let dead: Vec<String> = self
            .tunnels
            .iter_mut()
            .filter_map(|(id, tunnel)| tunnel.is_dead().then(|| id.clone()))
            .collect();
        let removed = !dead.is_empty();
        for id in dead {
            self.tunnels.remove(&id);
            self.client.disconnect(id.clone());
            if self.is_paused(&id) {
                continue;
            }
            self.retry(id, 0, "The SSH connection closed.".into(), updates);
        }
        if removed {
            self.emit_reserved_ports(updates);
        }
        let now = Instant::now();
        let due_ids: Vec<String> = self
            .retries
            .iter()
            .filter(|(_, retry)| retry.due <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in due_ids {
            let Some(config) = self.manager.get_gateway(id.clone()) else {
                continue;
            };
            if config.paused {
                let retry_cancel = self.connects.cancel_retry(&id);
                self.apply_retry_cancel(&id, retry_cancel);
                continue;
            }
            let Some(generation) = self.connects.begin_retry_ssh(&id) else {
                continue;
            };
            // Off the request loop: only run `ssh::connect` here. `connect_tunneled` is fenced by
            // `connects.on_retry_ssh_done` back on the worker loop so an obsolete retry can never
            // mutate the core connection.
            let (gw_id, dialled_tx) = (id.clone(), self.dialled_tx.clone());
            let task = tokio::spawn(async move {
                let result = ssh::connect(&config).await;
                let _ = dialled_tx.send(Dialled::SshDone {
                    id: gw_id,
                    generation,
                    result,
                });
            });
            if let Some(prev) = self.retry_aborts.insert(id, task.abort_handle()) {
                prev.abort();
            }
        }
    }

    fn retry(
        &mut self,
        id: String,
        attempt: u32,
        message: String,
        updates: &UnboundedSender<Update>,
    ) {
        if self.is_paused(&id) || self.connects.schedule_retry(&id, attempt).is_none() {
            return;
        }
        let delay_ms = reconnect_backoff_delay_ms(attempt, 1_000, 30_000);
        let _ = updates.send(Update::Connection(
            id.clone(),
            ConnectionStatus::Reconnecting {
                attempt,
                delay_ms,
                message: message.clone(),
            },
        ));
        self.retries.insert(
            id,
            Retry {
                due: Instant::now() + Duration::from_millis(delay_ms),
                message,
            },
        );
    }

    fn retry_failed(
        &mut self,
        id: String,
        next_attempt: u32,
        message: String,
        updates: &UnboundedSender<Update>,
    ) {
        self.retry_aborts.remove(&id);
        let fallback = self.retries.remove(&id).map(|r| r.message).unwrap_or_default();
        self.retry(id, next_attempt, if message.is_empty() { fallback } else { message }, updates);
    }

    fn focus_gateway(
        &mut self,
        gateway: String,
        session: Option<(String, String)>,
        updates: &UnboundedSender<Update>,
    ) {
        let cancel = self.connects.on_focus_gateway(&gateway);
        self.apply_cancel(cancel);
        if self.gateway.as_ref() != Some(&gateway) {
            self.gateway = Some(gateway.clone());
            self.roster = None;
            let help = {
                let map = self.commands.lock().unwrap_or_else(|e| e.into_inner());
                slash::help(map.get(&gateway).map(Vec::as_slice).unwrap_or_default())
            };
            let _ = updates.send(Update::Commands(gateway, help));
        }
        self.session = session;
    }

    fn redialled(&mut self, event: Dialled, updates: &UnboundedSender<Update>) {
        match event {
            Dialled::SshDone {
                id,
                generation,
                result,
            } => match self
                .connects
                .on_retry_ssh_done(&id, generation, result.is_ok())
            {
                RetrySshDecision::ConnectTunnel { generation } => {
                    let Ok(tunnel) = result else { return };
                    if self.is_paused(&id) {
                        drop(tunnel);
                        let retry_cancel = self.connects.cancel_retry(&id);
                        self.apply_retry_cancel(&id, retry_cancel);
                        return;
                    }
                    let (client, dialled_tx) = (self.client.clone(), self.dialled_tx.clone());
                    let gw_id = id.clone();
                    let task = tokio::spawn(async move {
                        let res = client
                            .connect_tunneled(gw_id.clone(), tunnel.api_port, tunnel.control_port)
                            .await
                            .map(|()| tunnel)
                            .map_err(error_message);
                        let _ = dialled_tx.send(Dialled::TunnelConnected {
                            id: gw_id,
                            generation,
                            result: res,
                        });
                    });
                    if let Some(prev) = self.retry_aborts.insert(id, task.abort_handle()) {
                        prev.abort();
                    }
                }
                RetrySshDecision::Failed { next_attempt } => {
                    let Err(failure) = result else { return };
                    if failure.asked {
                        self.retry_aborts.remove(&id);
                        self.retries.remove(&id);
                        let _ = updates.send(Update::Connection(
                            id,
                            ConnectionStatus::Failed {
                                message: failure.message,
                            },
                        ));
                    } else {
                        self.retry_failed(id, next_attempt, failure.message, updates);
                    }
                }
                RetrySshDecision::IgnoreStale => {}
            },
            Dialled::TunnelConnected {
                id,
                generation,
                result,
            } => match self
                .connects
                .on_retry_tunnel_connected(&id, generation, result.is_ok())
            {
                RetryConnectDecision::Connected => {
                    self.retry_aborts.remove(&id);
                    self.retries.remove(&id);
                    if let Ok(tunnel) = result {
                        self.tunnels.insert(id.clone(), tunnel);
                        self.emit_reserved_ports(updates);
                        // Lists may have moved on while we were away.
                        let _ = updates.send(Update::Changed(id));
                    }
                }
                RetryConnectDecision::Failed { next_attempt } => {
                    if let Err(message) = result {
                        self.retry_failed(id, next_attempt, message, updates);
                    }
                }
                RetryConnectDecision::IgnoreStale => {}
            },
        }
    }

    fn handle_connect_failure(
        &mut self,
        id: String,
        generation: u64,
        is_p2p: bool,
        failure: ConnectFailure,
        set_gateway_on_retry: bool,
        updates: &UnboundedSender<Update>,
    ) {
        let retrying = matches!(
            self.client.connection_status(id.clone()),
            ConnectionStatus::Reconnecting { .. }
        );
        if self.client.is_connected(id.clone()) {
            self.complete_connect(id, false, is_p2p, None, updates);
        } else if retrying || (is_p2p && failure.p2p_kind == Some(P2pDialErrorKind::Suspended)) {
            // Core's reconnect loop keeps dialling: a P2P connect made while asleep waits for
            // wake, and one that failed for a reason that may pass tries again with backoff.
            // Remember that `complete_connect` (registry refresh, sidebar, commands catalog) must
            // run on the first `Connected` status, and clear UI busy state without overwriting
            // "Reconnecting…".
            if set_gateway_on_retry {
                self.gateway = Some(id.clone());
            }
            self.connects.await_core_reconnect(&id, generation);
            let _ = updates.send(Update::Failed(String::new()));
        } else {
            let _ = updates.send(Update::Failed(failure.message));
        }
    }

    fn on_core_connected(&mut self, id: String, updates: &UnboundedSender<Update>) {
        // Core reserves any discovered gateway API port just before signalling `Connected`.
        self.emit_reserved_ports(updates);
        if !self.connects.take_core_reconnect(&id) {
            return;
        }
        if self.gateway.as_deref() != Some(id.as_str()) {
            return;
        }
        let is_p2p = self
            .manager
            .get_gateway(id.clone())
            .is_some_and(|config| config.is_p2p());
        // Finishes a fresh `Request::Connect`, which dropped the old socket and its chats.
        self.complete_connect(id, true, is_p2p, None, updates);
    }

    fn connect_finished(&mut self, outcome: ConnectOutcome, updates: &UnboundedSender<Update>) {
        match self.connects.finish_connect(&outcome.id, outcome.generation) {
            ConnectFinishAction::ApplyActive => {
                self.connect_aborts.remove(&outcome.id);
                match outcome.result {
                    Ok(tunnel) => {
                        self.complete_connect(
                            outcome.id,
                            outcome.fresh,
                            outcome.is_p2p,
                            tunnel,
                            updates,
                        );
                    }
                    Err(failure) => {
                        self.handle_connect_failure(
                            outcome.id,
                            outcome.generation,
                            outcome.is_p2p,
                            failure,
                            true,
                            updates,
                        );
                    }
                }
            }
            ConnectFinishAction::AdoptSameGateway => {
                self.connect_aborts.remove(&outcome.id);
                let is_current = self.gateway.as_deref() == Some(outcome.id.as_str());
                match outcome.result {
                    Ok(tunnel) => {
                        if is_current {
                            self.complete_connect(
                                outcome.id,
                                outcome.fresh,
                                outcome.is_p2p,
                                tunnel,
                                updates,
                            );
                        } else {
                            if let Some(tunnel) = tunnel {
                                self.tunnels.insert(outcome.id.clone(), tunnel);
                                self.emit_reserved_ports(updates);
                            }
                            if outcome.is_p2p {
                                let _ = updates.send(Update::RegistryChanged(
                                    gateways::summaries(&self.manager),
                                ));
                            }
                        }
                    }
                    Err(failure) => {
                        if is_current {
                            self.handle_connect_failure(outcome.id, outcome.generation, outcome.is_p2p, failure, false, updates);
                        } else if matches!(
                            self.client.connection_status(outcome.id.clone()),
                            ConnectionStatus::Reconnecting { .. }
                        ) || (outcome.is_p2p && failure.p2p_kind == Some(P2pDialErrorKind::Suspended))
                        {
                            // Core's reconnect loop keeps dialling (asleep, or a failure that may pass).
                            self.connects.await_core_reconnect(&outcome.id, outcome.generation);
                        } else if !self.is_live(&outcome.id) {
                            let _ = updates.send(Update::Connection(outcome.id, ConnectionStatus::Failed { message: failure.message }));
                        }
                    }
                }
            }
            ConnectFinishAction::IgnoreStale => {}
        }
    }

    fn emit_reserved_ports(&self, updates: &UnboundedSender<Update>) {
        let mut ports = self.client.reserved_preview_ports();
        for tunnel in self.tunnels.values() {
            ports.push(tunnel.api_port);
            ports.push(tunnel.remote_api_port);
            if let Some(ctrl) = tunnel.control_port {
                ports.push(ctrl);
            }
        }
        ports.retain(|p| *p != 0);
        ports.sort_unstable();
        ports.dedup();
        let _ = updates.send(Update::ReservedPreviewPorts(ports));
    }

    fn complete_connect(
        &mut self,
        id: String,
        fresh: bool,
        is_p2p: bool,
        tunnel: Option<Tunnel>,
        updates: &UnboundedSender<Update>,
    ) {
        if let Some(tunnel) = tunnel {
            self.tunnels.insert(id.clone(), tunnel);
        }
        self.emit_reserved_ports(updates);
        self.gateway = Some(id.clone());
        let _ = updates.send(Update::Connected {
            gateway: id.clone(),
            fresh,
        });
        if is_p2p {
            let _ = updates.send(Update::RegistryChanged(gateways::summaries(&self.manager)));
            let p2p_client = self.client.clone();
            let p2p_id = id.clone();
            let p2p_updates = updates.clone();
            tokio::spawn(async move {
                let policy = p2p_client
                    .fetch_p2p_forward_policy(p2p_id.clone())
                    .await
                    .ok()
                    .flatten();
                let _ = p2p_updates.send(Update::P2pForwardPolicy {
                    gateway: p2p_id,
                    policy,
                });
            });
        }
        // A kept connection may be mid-reconnect: say so.
        let status = self.client.connection_status(id.clone());
        if !fresh && status != ConnectionStatus::Connected {
            let _ = updates.send(Update::Connection(id.clone(), status));
        }
        let client = self.client.clone();
        let commands = self.commands.clone();
        let updates = updates.clone();
        tokio::spawn(async move {
            let sidebar = client.sidebar(id.clone(), 50).await.map_err(error_message);
            let _ = updates.send(Update::Sidebar {
                gateway: id.clone(),
                manual: false,
                result: sidebar,
            });
            let missing = !commands
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&id);
            if fresh || missing {
                if let Ok(fetched) = client.commands_catalog(id.clone(), None, None).await {
                    commands
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id.clone(), fetched);
                }
            }
            let help = {
                let map = commands.lock().unwrap_or_else(|e| e.into_inner());
                slash::help(map.get(&id).map(Vec::as_slice).unwrap_or_default())
            };
            let _ = updates.send(Update::Commands(id, help));
        });
    }

    fn cancel_gateway_connect(&mut self, id: &str) {
        let (cancel, retry_cancel) = self.connects.on_pause_gateway(id);
        self.apply_cancel(cancel);
        self.apply_retry_cancel(id, retry_cancel);
    }

    fn stop_gateway_connection(&mut self, id: &str) {
        self.cancel_gateway_connect(id);
        if let Some(handle) = self.connect_aborts.remove(id) { handle.abort(); }
        self.tunnels.remove(id);
        if self.gateway.as_deref() == Some(id) { (self.gateway, self.session, self.roster) = (None, None, None); }
    }

    fn connect_foreground(&mut self, id: String, force: bool, updates: &UnboundedSender<Update>) -> Result<(), String> {
        if self.is_paused(&id) || self.is_signed_out_password(&id) {
            self.cancel_gateway_connect(&id);
            let _ = updates.send(Update::Connection(id, ConnectionStatus::Disconnected));
            return Ok(());
        }
        let (cancel, retry_cancel, reuse) = self.connects.prepare_connect(&id, force);
        self.apply_cancel(cancel);
        self.apply_retry_cancel(&id, retry_cancel);
        if reuse {
            if self.gateway.as_deref() != Some(id.as_str()) {
                (self.gateway, self.session, self.roster) = (None, None, None);
            }
            return Ok(());
        }
        (self.gateway, self.session, self.roster) = (None, None, None);
        if force || !self.is_live(&id) {
            let generation = self.connects.begin_fresh_connect(&id);
            self.spawn_connect(id, generation)?;
        } else {
            let is_p2p = self.manager.get_gateway(id.clone()).is_some_and(|c| c.is_p2p());
            self.complete_connect(id, false, is_p2p, None, updates);
        }
        Ok(())
    }

    async fn handle(
        &mut self,
        request: Request,
        updates: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        match request {
            Request::Edit { id, profile, edit } => {
                let gateway = self.gateway_id()?;
                let result = self.edit(&gateway, &id, profile, &edit).await;
                if result.is_ok() && edit.removes() {
                    if self.session.as_ref().is_some_and(|(open, _)| open == &id) {
                        self.session = None;
                    }
                    let _ = self.client.close_session(gateway.clone(), id.clone()).await;
                }
                let changed = result.is_ok();
                let _ = updates.send(Update::Edited { id, edit, result });
                if changed {
                    self.refresh(gateway, false, updates).await;
                }
            }
            Request::Projects(profiles) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let mut trees = Vec::new();
                    for profile in profiles {
                        let tree = load_projects(&client, &gateway, &profile).await;
                        trees.push((profile, tree));
                    }
                    let _ = updates.send(Update::Projects(gateway, trees));
                });
            }
            Request::ProjectSessions {
                gateway,
                profile,
                project,
                read,
            } => {
                if self.gateway.as_deref() != Some(gateway.as_str()) || self.is_paused(&gateway) {
                    let _ = updates.send(Update::ProjectSessions {
                        gateway,
                        profile,
                        project,
                        generation: read.generation,
                        result: Err("Not connected to the gateway.".into()),
                    });
                    return Ok(());
                }
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .project_sessions(
                            gateway.clone(),
                            Some(profile.clone()),
                            project.clone(),
                            read.cursor,
                            read.limit,
                        )
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::ProjectSessions {
                        gateway,
                        profile,
                        project,
                        generation: read.generation,
                        result,
                    });
                });
            }
            Request::EditProject { profile, edit } => {
                let gateway = self.gateway_id()?;
                let folders_changed = match &edit {
                    ProjectEdit::AddFolder { id, .. }
                    | ProjectEdit::RemoveFolder { id, .. }
                    | ProjectEdit::MakePrimary { id, .. } => Some(id.clone()),
                    _ => None,
                };
                let result = edit_project(&self.client, &gateway, &profile, edit).await;
                let reload = result.is_ok();
                let _ = updates.send(Update::ProjectEdited(result));
                if reload {
                    if let Some(project) = folders_changed {
                        let _ = updates.send(Update::ProjectFoldersChanged {
                            gateway: gateway.clone(),
                            profile: profile.clone(),
                            project,
                        });
                    }
                    let tree = load_projects(&self.client, &gateway, &profile).await;
                    let _ = updates.send(Update::Projects(gateway, vec![(profile, tree)]));
                }
            }
            Request::NewIn { profile, cwd } => {
                let gateway = self.gateway_id()?;
                let snapshot = self
                    .client
                    .create_session(
                        gateway.clone(),
                        Some(profile),
                        CreateSessionOptions {
                            cwd: Some(cwd),
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(error_message)?;
                self.open(gateway, snapshot, updates).await?;
            }
            Request::Archived(profiles) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = archived(&client, gateway.clone(), profiles).await;
                    let _ = updates.send(Update::Archived(gateway, result));
                });
            }
            Request::TopicNames(profiles) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let mut names = HashMap::new();
                    for profile in profiles {
                        // Without REST access the rows keep their "Topic #…" stand-ins.
                        if let Ok(topics) = client
                            .topic_names(gateway.clone(), Some(profile.clone()))
                            .await
                        {
                            names.insert(profile, topics);
                        }
                    }
                    let _ = updates.send(Update::TopicNames(gateway, names));
                });
            }
            Request::RenameTopic {
                profile,
                chat_id,
                thread_id,
                name,
            } => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .set_topic_name(
                            gateway.clone(),
                            Some(profile.clone()),
                            chat_id,
                            thread_id,
                            name.clone(),
                        )
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::TopicRenamed {
                        gateway,
                        profile,
                        name,
                        result,
                    });
                });
            }
            Request::FlushGroupDrop(done) => {
                let _ = done.send(());
            }
            Request::Group { gateway, work } => match work {
                // Core performs `group_drop_send_if_matching` atomically under its own journal
                // lock, so run `DropSend` immediately inline without waiting behind a stuck
                // network send (while keeping FIFO ordering ahead of any subsequent `Open`/`Sync`).
                GroupWork::DropSend { room, event_id } => {
                    let key = GroupRoomKey::new(gateway.clone(), None, room.clone());
                    let result = drop_send_matching(self.client.as_ref(), &key, &event_id);
                    let _ = updates.send(Update::Group(
                        gateway,
                        Box::new(GroupUpdate::Dropped { room, result }),
                    ));
                }
                work => {
                    let journal_access = match &work {
                        GroupWork::Send { room, .. } => {
                            let key = GroupRoomKey::new(gateway.clone(), None, room.clone());
                            Some(match self.group_journal_locks.try_acquire(&key) {
                                Ok(guard) => RoomJournalAccess::Held(guard),
                                Err(lock) => RoomJournalAccess::Wait(lock),
                            })
                        }
                        GroupWork::Open { room, .. } | GroupWork::Read { room, .. } => {
                            let key = GroupRoomKey::new(gateway.clone(), None, room.clone());
                            Some(match self.group_read_locks.try_acquire(&key) {
                                Ok(guard) => RoomJournalAccess::Held(guard),
                                Err(lock) => RoomJournalAccess::Wait(lock),
                            })
                        }
                        _ => None,
                    };
                    tokio::spawn(groups::perform(
                        self.client.clone(),
                        gateway,
                        work,
                        journal_access,
                        updates.clone(),
                    ));
                }
            },
            Request::Compose {
                gateway,
                id,
                profile,
                work,
            } => {
                let client = self.client.clone();
                let fence = self.fence.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let key = (gateway.clone(), id.clone());
                    let done = composing::perform(client, fence, gateway, id, profile, work).await;
                    reply(&updates, Some(key), Update::Composed(Box::new(done)));
                });
            }
            Request::Chat { id, profile, work } => {
                let gateway = self.gateway_id()?;
                // Compress and undo rewrite the transcript, and a branch is a new chat: show
                // what the owner now holds.
                let reload = matches!(
                    work,
                    ChatWork::Compress | ChatWork::Undo | ChatWork::Rewind(_)
                );
                let changed = reload
                    || matches!(
                        work,
                        ChatWork::Branch | ChatWork::BranchFrom(_) | ChatWork::Unread(_)
                    );
                let result = chat_tools::perform(&self.client, &gateway, &id, &profile, work).await;
                let shown = match &result {
                    Ok(ChatDone::Branched(session)) => Some(session.clone()),
                    Ok(_) if reload => Some(id.clone()),
                    _ => None,
                };
                let ok = result.is_ok();
                if let Some(session) = shown {
                    let snapshot = self
                        .client
                        .resume_session(gateway.clone(), session, Some(profile), true)
                        .await
                        .map_err(error_message)?;
                    self.open(gateway.clone(), snapshot, updates).await?;
                }
                let _ = updates.send(Update::Chat(gateway.clone(), id, Box::new(result)));
                if ok && changed {
                    self.refresh(gateway, false, updates).await;
                }
            }
            Request::Bots => {
                let gateway = self.gateway_id()?;
                self.load_roster(&gateway, updates).await;
            }
            Request::BotDetails(name) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .describe_profile(gateway.clone(), name.clone())
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::BotDetails(gateway, name, result));
                });
            }
            Request::Bot(work) => {
                let gateway = self.gateway_id()?;
                let deleted = match &work {
                    BotWork::Delete { name } => Some(name.clone()),
                    _ => None,
                };
                let result =
                    bots::perform(&self.client, &gateway, self.roster.as_ref(), work).await;
                let open = result.as_ref().ok().and_then(|done| done.open.clone());
                if result.is_ok()
                    && let Some(name) = &deleted
                    && self
                        .session
                        .as_ref()
                        .is_some_and(|(_, profile)| profile == name)
                {
                    self.session = None;
                }
                let changed = result.is_ok();
                let _ = updates.send(Update::BotDone(
                    result.map(|done| (done.notice, done.confirm)),
                ));
                self.load_roster(&gateway, updates).await;
                if changed && deleted.is_some() {
                    self.refresh(gateway.clone(), false, updates).await;
                }
                if let Some((name, kickoff)) = open {
                    self.open_bot(gateway, name, None, kickoff, updates).await?;
                }
            }
            Request::BotModels(profile) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .model_options(gateway.clone(), None, profile)
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::BotModels(gateway, result));
                });
            }
            Request::Routines(name) => {
                let gateway = self.gateway_id()?;
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .bot_routines(gateway.clone(), name.clone())
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::Routines(gateway, name, result));
                });
            }
            Request::RoutineAction { name, job, action } => {
                let gateway = self.gateway_id()?;
                let result = self
                    .client
                    .bot_routine_action(gateway.clone(), name.clone(), job, action)
                    .await
                    .map(|_| ())
                    .map_err(error_message);
                let _ = updates.send(Update::RoutineDone(result));
                let routines = self
                    .client
                    .bot_routines(gateway.clone(), name.clone())
                    .await
                    .map_err(error_message);
                let _ = updates.send(Update::Routines(gateway, name, routines));
            }
            Request::ResolveShareBot { gateway, profile, reply } => {
                let client = self.client.clone();
                tokio::spawn(async move {
                    let opened = client.open_bot_chat(gateway, profile, None, true).await;
                    let _ = reply.send(opened.ok().flatten());
                });
            }
            Request::OpenBot { name, canonical } => {
                let gateway = self.gateway_id()?;
                self.open_bot(gateway, name, canonical, false, updates)
                    .await?;
            }
            Request::Workspace { id, target, work } => {
                let selected = self.gateway.as_ref() == Some(&target.gateway)
                    && self.session.as_ref().is_some_and(|(id, profile)| {
                        id == &target.session && profile == &target.profile
                    });
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = if selected {
                        workspace::perform(&client, target, work).await
                    } else {
                        Err("Open the session before loading its workspace.".into())
                    };
                    let _ = updates.send(Update::Workspace { id, result });
                });
            }
            Request::Background {
                gateway,
                session,
                profile,
                id,
                work,
            } => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let key = (gateway.clone(), session.clone());
                    let result =
                        background_work::perform(&client, gateway, session, profile, work).await;
                    reply(&updates, Some(key), Update::Background { id, result });
                });
            }
            Request::Search {
                id,
                gateway,
                profiles,
                query,
            } => {
                let selected = self.gateway.as_ref() == Some(&gateway);
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = if selected {
                        search_profiles(&client, gateway, profiles, query).await
                    } else {
                        Err("Connect a gateway to search chats.".into())
                    };
                    let _ = updates.send(Update::Search { id, result });
                });
            }
            Request::Registry { id, work } => {
                let result = self.registry(work);
                let summaries = gateways::summaries(&self.manager);
                sync_gateway_flags(&summaries);
                // Always emit the latest registry snapshot so UI stays consistent even on a
                // partial removal error (e.g., key-store cleanup failure in core).
                let _ = updates.send(Update::RegistryChanged(summaries));
                self.emit_reserved_ports(updates);
                let _ = updates.send(Update::Registry { id, result });
            }
            Request::PasswordAuth { id, work } => match work {
                AuthWork::SignIn { draft, username, mut password } => {
                    match gateways::build_config(&self.manager, *draft) {
                        Ok((config, _)) => {
                            let (client, manager, updates) = (self.client.clone(), self.manager.clone(), updates.clone());
                            tokio::spawn(async move {
                                let secret = std::mem::take(&mut *password);
                                let result = hermes_core::sign_in_gateway(client, config, username, secret)
                                    .await
                                    .map(|saved| AuthOutcome::SignedIn(Box::new(saved)))
                                    .map_err(|error| gateway_auth::sign_in_error_text(&error));
                                if result.is_ok() {
                                    let summaries = gateways::summaries(&manager);
                                    sync_gateway_flags(&summaries);
                                    let _ = updates.send(Update::RegistryChanged(summaries));
                                }
                                let _ = updates.send(Update::PasswordAuth { id, result });
                            });
                        }
                        Err(error) => { let _ = updates.send(Update::PasswordAuth { id, result: Err(error) }); }
                    }
                }
                AuthWork::SignOut(gateway_id) => {
                    self.stop_gateway_connection(&gateway_id);
                    let result = hermes_core::sign_out_gateway(self.client.clone(), gateway_id.clone())
                        .await
                        .map(|()| AuthOutcome::SignedOut)
                        .map_err(|error| gateway_auth::sign_in_error_text(&error));
                    let summaries = gateways::summaries(&self.manager);
                    sync_gateway_flags(&summaries);
                    let _ = updates.send(Update::RegistryChanged(summaries));
                    if result.is_ok() { let _ = updates.send(Update::Connection(gateway_id, ConnectionStatus::Disconnected)); }
                    let _ = updates.send(Update::PasswordAuth { id, result });
                }
            },
            Request::SetPaused { id, paused, foreground } => {
                let res = self.client.set_gateway_paused(id.clone(), paused);
                let summaries = gateways::summaries(&self.manager);
                sync_gateway_flags(&summaries);
                match res {
                    Ok(_) => {
                        if paused {
                            self.stop_gateway_connection(&id);
                            let _ = updates.send(Update::Connection(id.clone(), ConnectionStatus::Disconnected));
                        }
                        let _ = updates.send(Update::RegistryChanged(summaries));
                        let _ = updates.send(Update::PausedChanged { id: id.clone(), paused, foreground });
                        if !paused && self.manager.get_gateway(id.clone()).is_some_and(|c| gateway_auth::should_auto_redial(&c)) {
                            if foreground {
                                if let Err(error) = self.connect_foreground(id, false, updates) {
                                    let _ = updates.send(Update::Failed(error));
                                }
                            } else if !self.is_live(&id) {
                                if let Some(generation) = self.connects.begin_background_connect(&id)
                                    && let Err(error) = self.spawn_connect(id.clone(), generation)
                                {
                                    let _ = self.connects.finish_connect(&id, generation);
                                    let _ = updates.send(Update::PausedFailed(error));
                                }
                            }
                        }
                    }
                    Err(error) => {
                        let _ = updates.send(Update::RegistryChanged(summaries));
                        let _ = updates.send(Update::PausedFailed(pairing::error_text(&error)));
                    }
                }
            }
            Request::PairP2p {
                id,
                secret,
                name,
                operator,
                make_active,
            } => {
                let (client, manager) = (self.client.clone(), self.manager.clone());
                let updates = updates.clone();
                // The core finishes a pairing it has started even if this task is dropped.
                tokio::spawn(async move {
                    let stages = Box::new(PairingStages {
                        id,
                        updates: updates.clone(),
                    });
                    let result = client
                        .redeem_p2p_invite_secret(
                            secret,
                            name,
                            operator,
                            make_active,
                            pairing::PAIRING_TIMEOUT_MS,
                            stages,
                        )
                        .await
                        .map_err(|error| pairing::error_text(&error));
                    // Saved, kept as pending, or cleaned up: the list shows what is there now.
                    let summaries = gateways::summaries(&manager);
                    sync_gateway_flags(&summaries);
                    let _ = updates.send(Update::RegistryChanged(summaries));
                    let _ = updates.send(Update::P2p(P2pUpdate::Paired {
                        id,
                        make_active,
                        result,
                    }));
                });
            }
            Request::ProbeP2p(gateway) => {
                let (client, manager) = (self.client.clone(), self.manager.clone());
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .probe_p2p_gateway(gateway.clone(), pairing::PROBE_TIMEOUT_MS)
                        .await
                        .map_err(|error| pairing::error_text(&error));
                    if result.is_ok() {
                        let _ =
                            updates.send(Update::RegistryChanged(gateways::summaries(&manager)));
                    }
                    let _ = updates.send(Update::P2p(P2pUpdate::Probed { gateway, result }));
                });
            }
            Request::P2pDiagnostics(gateway_id) => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let report = client.p2p_diagnostics_report(gateway_id).await;
                    let _ = updates.send(Update::P2p(P2pUpdate::Diagnostics { report }));
                });
            }
            Request::SetBotRelay(enabled) => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let status = crate::settings_device::set_relay(client, enabled).await;
                    let _ = updates.send(Update::BotRelay(status));
                });
            }
            Request::BotRelayStatus => {
                let _ = updates.send(Update::BotRelay(self.client.bot_relay_status()));
            }
            Request::P2pDebugLog(app_version) => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let report = client.p2p_debug_log_export(app_version).await;
                    let _ = updates.send(Update::P2p(P2pUpdate::DebugLog { report }));
                });
            }
            Request::Settings {
                id,
                target,
                page,
                work,
            } => {
                let connected = self.gateway.as_ref() == Some(&target.gateway);
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = if connected {
                        preferences::perform(&client, target, page, work)
                            .await
                            .map(Box::new)
                    } else {
                        Err("Connect this gateway before editing its settings.".into())
                    };
                    let _ = updates.send(Update::Settings { id, result });
                });
            }
            Request::Connect { id, force } => self.connect_foreground(id, force, updates)?,
            Request::ShowGateway(gateway) => self.focus_gateway(gateway, None, updates),
            Request::Focus {
                gateway,
                id,
                profile,
            } => self.focus_gateway(gateway, Some((id, profile)), updates),
            Request::Release { gateway, id } => {
                if self.gateway.as_ref() == Some(&gateway)
                    && self.session.as_ref().is_some_and(|(open, _)| open == &id)
                {
                    self.session = None;
                }
                let _ = self.client.close_session(gateway, id).await;
            }
            Request::Sync(gateway) => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = client
                        .sidebar(gateway.clone(), 50)
                        .await
                        .map_err(error_message);
                    let _ = updates.send(Update::Synced(gateway, result));
                });
            }
            Request::Refresh => self.refresh(self.gateway_id()?, true, updates).await,
            Request::Open {
                gateway,
                id,
                profile,
            } => {
                let same_current = self.gateway.as_ref() == Some(&gateway)
                    && self
                        .session
                        .as_ref()
                        .is_some_and(|(current, _)| current == &id);
                let snapshot = self
                    .client
                    .resume_session(gateway.clone(), id.clone(), Some(profile), true)
                    .await;
                if snapshot.is_err() && !same_current {
                    let _ = self.client.close_session(gateway.clone(), id).await;
                }
                let snapshot = snapshot.map_err(error_message)?;
                self.gateway = Some(gateway.clone());
                self.open(gateway, snapshot, updates).await?;
            }
            Request::New(profile) => {
                let gateway = self.gateway_id()?;
                let snapshot = self
                    .client
                    .create_session(gateway.clone(), profile, CreateSessionOptions::default())
                    .await
                    .map_err(error_message)?;
                self.open(gateway, snapshot, updates).await?;
            }
            Request::AdoptSession {
                session_id,
                profile,
            } => {
                self.session = Some((session_id, profile));
            }
            Request::SendDraft {
                draft_id,
                gateway,
                profile,
                options,
                existing_session_id,
                needs_upload,
                cached_prepared,
                text,
                files,
            } => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let next_step = crate::draft_store::draft_resume_step(
                        !files.is_empty(),
                        needs_upload,
                        cached_prepared.as_ref(),
                    );
                    let (session_id, snapshot) = if let Some(sid) = existing_session_id {
                        match client
                            .resume_session(gateway.clone(), sid.clone(), Some(profile.clone()), false)
                            .await
                        {
                            Ok(snap) => (sid, snap),
                            Err(e) => {
                                let _ = updates.send(Update::DraftFailed {
                                    draft_id,
                                    step: next_step,
                                    session_id: Some(sid),
                                    message: error_message(e),
                                });
                                return;
                            }
                        }
                    } else {
                        match client
                            .create_session(gateway.clone(), Some(profile.clone()), options)
                            .await
                        {
                            Ok(snap) => {
                                let sid = snap.session_id.clone();
                                let _ = updates.send(Update::DraftCreated {
                                    draft_id: draft_id.clone(),
                                    gateway: gateway.clone(),
                                    session_id: sid.clone(),
                                });
                                (sid, snap)
                            }
                            Err(e) => {
                                let _ = updates.send(Update::DraftFailed {
                                    draft_id,
                                    step: hermes_core::design::DraftSendStep::Create,
                                    session_id: None,
                                    message: error_message(e),
                                });
                                return;
                            }
                        }
                    };

                    let (prompt, uploaded) = if files.is_empty() {
                        (text.clone(), Vec::new())
                    } else if matches!(next_step, hermes_core::design::DraftSendStep::Submit)
                        && let Some(batch) = cached_prepared
                        && let Some(prompt) = batch.prompt(&text)
                    {
                        let files = batch.files.iter().map(hermes_core::PromptAttachment::from).collect();
                        (prompt, files)
                    } else {
                        match attachments::stage(
                            &client,
                            &gateway,
                            &session_id,
                            &profile,
                            &text,
                            &files,
                            false,
                        )
                        .await
                        {
                            Ok(p) => {
                                let _ = updates.send(Update::DraftAttachmentsUploaded {
                                    draft_id: draft_id.clone(),
                                    references: p.references,
                                    files: p.files.clone(),
                                    notes: p.notes.clone(),
                                });
                                (p.text, p.files)
                            }
                            Err(e) => {
                                let _ = updates.send(Update::DraftFailed {
                                    draft_id,
                                    step: hermes_core::design::DraftSendStep::Upload,
                                    session_id: Some(session_id),
                                    message: e.to_string(),
                                });
                                return;
                            }
                        }
                    };

                    match client
                        .submit_prompt(
                            gateway.clone(),
                            session_id.clone(),
                            Some(profile.clone()),
                            prompt,
                            uploaded,
                        )
                        .await
                    {
                        Ok(receipt) if matches!(receipt.status.as_str(), "started" | "queued" | "terminal") => {
                            let _ = updates.send(Update::DraftPromoted {
                                draft_id,
                                gateway,
                                snapshot: Box::new(snapshot),
                                text,
                                attachments: files,
                            });
                        }
                        Ok(receipt) => {
                            let _ = updates.send(Update::DraftFailed {
                                draft_id,
                                step: hermes_core::design::DraftSendStep::Submit,
                                session_id: Some(session_id),
                                message: format!("Unexpected prompt status: {}", receipt.status),
                            });
                        }
                        Err(e) => {
                            let _ = updates.send(Update::DraftFailed {
                                draft_id,
                                step: hermes_core::design::DraftSendStep::Submit,
                                session_id: Some(session_id),
                                message: error_message(e),
                            });
                        }
                    }
                });
            }
            Request::Send {
                gateway,
                id,
                profile,
                attempt,
                text,
                files,
                messaging,
            } => {
                let key = Some((gateway.clone(), id.clone()));
                let client = self.client.clone();
                let updates = updates.clone();
                let send_key = (gateway.clone(), id.clone(), attempt);
                let send_cancels = self.send_cancels.clone();
                let cancel_rx = send_cancels.register(gateway.clone(), id.clone(), attempt);
                tokio::spawn(async move {
                    let result = async {
                        let prepared = send_cancels
                            .run_cancellable_stage(
                                &send_key,
                                cancel_rx,
                                attachments::stage(
                                    &client, &gateway, &id, &profile, &text, &files, messaging,
                                ),
                            )
                            .await?;
                        reply(
                            &updates,
                            key.clone(),
                            Update::PromptReady {
                                attempt,
                                notes: prepared.notes,
                            },
                        );
                        let receipt = client
                            .submit_prompt(
                                gateway,
                                id,
                                Some(profile),
                                prepared.text,
                                prepared.files,
                            )
                            .await
                            .map_err(crate::chat_submit::SubmitError::Core)?;
                        match receipt.status.as_str() {
                            "started" | "queued" => Ok(()),
                            status => Err(crate::chat_submit::SubmitError::UnexpectedStatus(
                                status.to_owned(),
                            )),
                        }
                    }
                    .await;
                    reply(&updates, key, Update::Submitted { attempt, result });
                });
            }
            Request::CancelSend {
                gateway,
                id,
                attempt,
            } => {
                self.send_cancels.cancel(&gateway, &id, attempt);
            }
            Request::Download {
                gateway,
                id,
                profile,
                path,
                destination,
            } => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = async {
                        if crate::media_store::classify_remote(&path)
                            != crate::media_store::RemoteFileAction::GatewayPath
                        {
                            return Err("Blocked unsupported file path.".into());
                        }
                        client
                            .fs_download(
                                gateway,
                                Some(profile),
                                Some(id),
                                "/".into(),
                                path,
                                destination,
                            )
                            .await
                            .map(|_| ())
                            .map_err(error_message)
                    }
                    .await;
                    let _ = updates.send(Update::Downloaded(result));
                });
            }
            Request::Media {
                key,
                id,
                profile,
                kind,
            } => {
                let client = self.client.clone();
                let updates = updates.clone();
                tokio::spawn(async move {
                    let result = async {
                        let file = match &key {
                            crate::media::MediaKey::Local(local) => local.clone(),
                            crate::media::MediaKey::Gateway { gateway, path } => {
                                if crate::media_store::classify_remote(path)
                                    != crate::media_store::RemoteFileAction::GatewayPath
                                {
                                    return Err("Blocked unsupported media link.".into());
                                }
                                let file = crate::media_store::destination(gateway, path);
                                if !file.exists() {
                                    let parent = file.parent().ok_or("No media folder")?;
                                    // Each in-flight download uses an exclusive unique temp file.
                                    let part = crate::media_store::TempPart::create(parent, "media")
                                        .map_err(|error| error.to_string())?;
                                    client
                                        .fs_download(
                                            gateway.clone(),
                                            profile,
                                            id,
                                            "/".into(),
                                            path.clone(),
                                            part.path().to_string_lossy().into_owned(),
                                        )
                                        .await
                                        .map_err(error_message)?;
                                    part.persist(&file).map_err(|error| error.to_string())?;
                                    crate::media_store::prune_media_cache();
                                }
                                file
                            }
                        };
                        crate::media::prepare(file, kind).await
                    }
                    .await;
                    let _ = updates.send(Update::Media(key, result));
                });
            }
            Request::AnswerApproval {
                gateway,
                id,
                row,
                target,
                choice,
            } => {
                let key = Some((gateway.clone(), id.clone()));
                let result = self
                    .client
                    .respond_approval(gateway, id, target.id.clone(), choice.as_str().into(), target.generation)
                    .await;
                reply(
                    updates,
                    key,
                    Update::ApprovalAnswered {
                        row,
                        target,
                        choice,
                        result,
                    },
                );
            }
            Request::AnswerClarify {
                gateway,
                id,
                row,
                prompt_id,
                answer,
            } => {
                let key = Some((gateway.clone(), id.clone()));
                let result = match &answer {
                    Answer::Lock { question, answer } => {
                        self.client
                            .lock_clarify_answer(
                                gateway,
                                prompt_id,
                                question.clone(),
                                answer.clone(),
                            )
                            .await
                    }
                    Answer::Submit(answers) => {
                        self.client
                            .respond_clarify(gateway, id, prompt_id, answers.clone())
                            .await
                    }
                }
                .map_err(error_message);
                reply(
                    updates,
                    key,
                    Update::ClarifyAnswered {
                        row,
                        answer,
                        result,
                    },
                );
            }
            Request::AnswerSecure {
                gateway,
                session,
                row,
                id,
                sudo,
                mut value,
            } => {
                let key = Some((gateway.clone(), session));
                let value = std::mem::take(&mut *value);
                let result = if sudo {
                    self.client.respond_sudo(gateway, id, value).await
                } else {
                    self.client.respond_secret(gateway, id, value).await
                };
                let result = match result {
                    Err(hermes_core::HermesError::Unavailable { .. }) | Ok(()) => Ok(()),
                    Err(error) => Err(error_message(error)),
                };
                reply(updates, key, Update::SecureAnswered { row, result });
            }
            Request::Slash {
                gateway,
                id,
                profile,
                command,
                running,
            } => {
                let result = self
                    .run_slash(gateway.clone(), id.clone(), profile, command, running, updates)
                    .await;
                // The key is read afterwards: `/new` or `/branch` moves on to another chat.
                reply(
                    updates,
                    self.key().or(Some((gateway, id))),
                    Update::SlashFinished(result),
                );
            }
            Request::ConfirmModel {
                gateway,
                id,
                profile,
                model,
                provider,
            } => {
                let key = Some((gateway.clone(), id.clone()));
                let result = async {
                    let result = self
                        .client
                        .set_model(gateway, id, Some(profile), model.clone(), provider, true)
                        .await
                        .map_err(error_message)?;
                    Ok(slash::Outcome::Notice(
                        result
                            .confirm_message
                            .unwrap_or_else(|| format!("Model: {model} ({})", result.status)),
                    ))
                }
                .await;
                reply(updates, key, Update::SlashFinished(result));
            }
            Request::Stop {
                gateway,
                id,
                profile,
            } => {
                let key = Some((gateway.clone(), id.clone()));
                let result = self
                    .client
                    .interrupt(gateway, id, Some(profile))
                    .await
                    .map_err(error_message);
                reply(updates, key, Update::Stopped(result));
            }
            Request::PreviewRead {
                gateway,
                profile,
                session,
                root,
                path,
                semaphore,
                cancel,
                done,
            } => {
                if self.is_paused(&gateway) {
                    done(Err(PreviewReadError::Unavailable("Gateway is paused.".into())));
                    return Ok(());
                }
                let client = self.client.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        biased;
                        _ = cancel => {}
                        res = async {
                            let _permit = semaphore.acquire_owned().await.map_err(|_| {
                                PreviewReadError::Unavailable("Preview cancelled.".into())
                            })?;
                            client
                                .fs_read_file(gateway, Some(profile), Some(session), root, path)
                                .await
                                .map_err(classify_preview_read_error)
                        } => {
                            done(res);
                        }
                    }
                });
            }
            Request::PreviewStat {
                gateway,
                profile,
                session,
                root,
                path,
                mut reply,
            } => {
                if self.is_paused(&gateway) {
                    let _ = reply.send(Err(PreviewStatError { unsupported_route: false }));
                    return Ok(());
                }
                let client = self.client.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        biased;
                        _ = reply.closed() => {}
                        res = client.fs_stat(gateway, Some(profile), Some(session), root, path) => {
                            let mapped = res.map_err(|err| PreviewStatError {
                                unsupported_route: hermes_core::is_fs_stat_unsupported(&err),
                            });
                            let _ = reply.send(mapped);
                        }
                    }
                });
            }
            Request::ForwardPreview {
                gateway,
                remote_port,
                reply,
            } => {
                if self.is_paused(&gateway) {
                    let _ = reply.send(Err("Gateway is paused.".into()));
                    return Ok(());
                }
                let client = self.client.clone();
                tokio::spawn(async move {
                    match client.forward_preview(gateway.clone(), remote_port).await {
                        Ok(lease) => {
                            if reply.send(Ok(lease.clone())).is_err() {
                                // Caller dropped mid-pre-flight (tab closed / switched / paused):
                                // release immediately so no listener leaks.
                                client.release_preview(gateway, lease).await;
                            }
                        }
                        Err(err) => {
                            let _ = reply.send(Err(err.to_string()));
                        }
                    }
                });
            }
            Request::ReleasePreview { gateway, lease } => {
                let client = self.client.clone();
                tokio::spawn(async move {
                    client.release_preview(gateway, lease).await;
                });
            }
            Request::KanbanProbe { gateway, generation } => {
                if let Err(err) = self.check_kanban_eligible(&gateway) {
                    let _ = updates.send(Update::KanbanProbed { gateway, generation, result: Err(err) });
                    return Ok(());
                }
                let (client, updates) = (self.client.clone(), updates.clone());
                tokio::spawn(async move {
                    let result = client.kanban_boards(gateway.clone()).await.map_err(classify_kanban_error);
                    let _ = updates.send(Update::KanbanProbed { gateway, generation, result });
                });
            }
            Request::KanbanBoard { gateway, board, generation } => {
                if let Err(err) = self.check_kanban_eligible(&gateway) {
                    let _ = updates.send(Update::KanbanBoard { gateway, board, generation, result: Err(err) });
                    return Ok(());
                }
                let (client, updates) = (self.client.clone(), updates.clone());
                tokio::spawn(async move {
                    let result = client.kanban_board(gateway.clone(), board.clone(), None).await.map_err(classify_kanban_error);
                    let _ = updates.send(Update::KanbanBoard { gateway, board, generation, result });
                });
            }
            Request::KanbanTask { gateway, task_id, board, generation } => {
                if let Err(err) = self.check_kanban_eligible(&gateway) {
                    let _ = updates.send(Update::KanbanTask { gateway, task_id, generation, result: Err(err) });
                    return Ok(());
                }
                let (client, updates) = (self.client.clone(), updates.clone());
                tokio::spawn(async move {
                    let result = client.kanban_task(gateway.clone(), task_id.clone(), board).await
                        .map(Box::new).map_err(classify_kanban_error);
                    let _ = updates.send(Update::KanbanTask { gateway, task_id, generation, result });
                });
            }
            Request::KanbanWrite(request) => {
                if let Err(err) = self.check_kanban_eligible(&request.gateway) {
                    let _ = updates.send(Update::KanbanWritten { request, result: Err(err) });
                    return Ok(());
                }
                let (client, updates) = (self.client.clone(), updates.clone());
                tokio::spawn(async move {
                    let result = run_kanban_write(&client, &request).await.map_err(classify_kanban_error);
                    let _ = updates.send(Update::KanbanWritten { request, result });
                });
            }
            Request::KanbanNeedsYou { gateway, prior_boards, generation } => {
                if let Err(err) = self.check_kanban_scan_eligible(&gateway) {
                    let _ = updates.send(Update::KanbanNeedsYou { gateway, generation, result: Err(err) });
                    return Ok(());
                }
                let (client, updates) = (self.client.clone(), updates.clone());
                tokio::spawn(async move {
                    let result = client.kanban_needs_you(gateway.clone(), prior_boards).await.map_err(classify_kanban_error);
                    let _ = updates.send(Update::KanbanNeedsYou { gateway, generation, result });
                });
            }
        }
        Ok(())
    }

    /// Read-only eligibility check for K3 needs-you scans across every connected gateway (M4).
    fn check_kanban_scan_eligible(&self, gateway: &str) -> Result<(), KanbanError> {
        if self.is_paused(gateway)
            || self.client.connection_status(gateway.to_owned()) != ConnectionStatus::Connected
        {
            return Err(KanbanError::Other("Not connected to the gateway.".into()));
        }
        if !self.client.has_rest_access(gateway.to_owned()) {
            return Err(KanbanError::NoRest);
        }
        Ok(())
    }

    fn check_kanban_eligible(&self, gateway: &str) -> Result<(), KanbanError> {
        if self.gateway.as_deref() != Some(gateway) {
            return Err(KanbanError::Other("Not connected to the gateway.".into()));
        }
        self.check_kanban_scan_eligible(gateway)
    }

    async fn edit(
        &self,
        gateway: &str,
        id: &str,
        profile: String,
        edit: &SessionEdit,
    ) -> Result<Option<String>, String> {
        let (gateway, id, profile) = (gateway.to_owned(), id.to_owned(), Some(profile));
        let outcome = match edit {
            SessionEdit::Rename(title) => {
                self.client
                    .rename_session(gateway, id, profile, title.clone())
                    .await
            }
            SessionEdit::Pin(pinned) => {
                self.client
                    .set_session_pinned(gateway, id, profile, *pinned)
                    .await
            }
            SessionEdit::Archive(archived) => {
                self.client
                    .set_session_archived(gateway, id, profile, *archived)
                    .await
            }
            SessionEdit::Delete => self.client.delete_session(gateway, id, profile).await,
            SessionEdit::Move(cwd) => {
                return self
                    .client
                    .move_session_to_folder(gateway, id, profile, cwd.clone())
                    .await
                    .map(Some)
                    .map_err(error_message);
            }
        };
        outcome.map(|outcome| outcome.title).map_err(error_message)
    }

    fn registry(&mut self, work: RegistryWork) -> Result<String, String> {
        match work {
            RegistryWork::Save(draft) => {
                let saved = gateways::save(&self.manager, *draft)?;
                if self.is_signed_out_password(&saved) {
                    self.cancel_gateway_connect(&saved);
                    self.client.disconnect(saved.clone());
                }
                if self.gateway.as_ref() == Some(&saved) {
                    Ok("Gateway saved. Reconnect to use its updated settings.".into())
                } else {
                    Ok("Gateway saved.".into())
                }
            }
            RegistryWork::Remove(id) => {
                let result = self.manager.remove_gateway(id.clone()).map_err(error_message);
                // Only tear down connections if the gateway is actually removed from the registry
                // (core may surface key-store cleanup errors while keeping or marking the entry).
                if self.manager.get_gateway(id.clone()).is_none() {
                    let (cancel, retry_cancel) = self.connects.on_remove_gateway(&id);
                    self.apply_cancel(cancel);
                    self.apply_retry_cancel(&id, retry_cancel);
                    if let Some(handle) = self.connect_aborts.remove(&id) {
                        handle.abort();
                    }
                    self.client.disconnect(id.clone());
                    self.client.group_forget_gateway(&id);
                    self.tunnels.remove(&id);
                    self.group_journal_locks.forget_gateway(&id);
                    self.group_read_locks.forget_gateway(&id);
                    self.commands
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    if self.gateway.as_ref() == Some(&id) {
                        self.gateway = None;
                        self.session = None;
                        self.roster = None;
                    }
                }
                result.map(|()| "Gateway removed.".into())
            }
            RegistryWork::MakeDefault(id) => {
                self.manager.set_active_gateway(id).map_err(error_message)?;
                Ok("Default gateway updated.".into())
            }
        }
    }

    async fn run_slash(
        &mut self,
        gateway: String,
        id: String,
        profile: String,
        command: String,
        running: bool,
        updates: &UnboundedSender<Update>,
    ) -> Result<slash::Outcome, String> {
        let commands = self
            .commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&gateway)
            .cloned()
            .unwrap_or_default();
        let outcome = slash::run(
            &self.client,
            &gateway,
            &id,
            &profile,
            command,
            &commands,
            running,
        )
        .await?;
        match outcome {
            slash::Outcome::New(profile) => {
                let snapshot = self
                    .client
                    .create_session(
                        gateway.clone(),
                        Some(profile),
                        CreateSessionOptions::default(),
                    )
                    .await
                    .map_err(error_message)?;
                self.open(gateway, snapshot, updates).await?;
                Ok(slash::Outcome::Notice(String::new()))
            }
            slash::Outcome::Open { id, draft, retry } => {
                let draft = draft.filter(|text| !text.trim().is_empty());
                let reloaded = async {
                    let snapshot = self
                        .client
                        .resume_session(gateway.clone(), id, Some(profile), true)
                        .await
                        .map_err(error_message)?;
                    self.open(gateway, snapshot, updates).await
                }
                .await;
                if let Err(error) = reloaded {
                    if let Some(text) = draft {
                        let notice = if retry {
                            "Couldn't resend; the message was undone.".into()
                        } else {
                            error
                        };
                        return Ok(slash::Outcome::RecoverDraft { text, notice });
                    }
                    return Err(error);
                }
                Ok(match (draft, retry) {
                    (Some(text), true) => slash::Outcome::Send {
                        display: text.clone(),
                        text,
                    },
                    (Some(text), false) => slash::Outcome::Prefill(text),
                    (None, _) => slash::Outcome::Notice(String::new()),
                })
            }
            outcome => Ok(outcome),
        }
    }

    async fn load_roster(&mut self, gateway: &str, updates: &UnboundedSender<Update>) {
        let result = self
            .client
            .bot_roster(gateway.to_owned())
            .await
            .map_err(error_message);
        self.roster = result.as_ref().ok().cloned();
        let _ = updates.send(Update::Bots(gateway.to_owned(), result));
    }

    /// A bot's chat: the existing one resumed, or a new hidden "Bot Chat". A new chat sends the
    /// introduction turn when asked, or when its title did not land (an older gateway prunes an
    /// empty untitled chat), as desktop's `canonical-chat.ts` does.
    async fn open_bot(
        &mut self,
        gateway: String,
        name: String,
        canonical: Option<String>,
        kickoff: bool,
        updates: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        let opened = self
            .client
            .open_bot_chat(gateway.clone(), name.clone(), canonical, true)
            .await
            .map_err(|error| format!("Could not open the bot's chat. Try again. ({error})"))?
            .ok_or("The bot's chat could not be found.")?;
        match opened.snapshot {
            Some(snapshot) => {
                let session = snapshot.session_id.clone();
                self.open(gateway.clone(), snapshot, updates).await?;
                if opened.created && (kickoff || !opened.titled) {
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    self.client
                        .submit_prompt(gateway, session, Some(name), bot_kickoff_text(), Vec::new())
                        .await
                        .map_err(error_message)?;
                }
            }
            None => {
                let snapshot = self
                    .client
                    .resume_session(gateway.clone(), opened.session_id, Some(name), true)
                    .await
                    .map_err(error_message)?;
                self.open(gateway, snapshot, updates).await?;
            }
        }
        Ok(())
    }

    /// The current chat's key.
    fn key(&self) -> Option<(String, String)> {
        Some((self.gateway.clone()?, self.session.as_ref()?.0.clone()))
    }

    fn gateway_id(&self) -> Result<String, String> {
        self.gateway
            .clone()
            .ok_or_else(|| "Connect a gateway first".to_owned())
    }

    async fn refresh(&self, gateway: String, manual: bool, updates: &UnboundedSender<Update>) {
        let result = self
            .client
            .sidebar(gateway.clone(), 50)
            .await
            .map_err(error_message);
        let _ = updates.send(Update::Sidebar {
            gateway,
            manual,
            result,
        });
    }

    async fn open(
        &mut self,
        gateway: String,
        snapshot: SessionSnapshot,
        updates: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        if snapshot.session_id.is_empty() {
            return Err("Gateway returned a session without an ID".into());
        }
        // The chat shown before stays followed: the window keeps it live.
        self.session = Some((snapshot.session_id.clone(), snapshot.profile.clone()));
        let _ = updates.send(Update::Opened(gateway, Box::new(snapshot)));
        Ok(())
    }
}

/// Sends a chat's outcome labelled with the chat, so the window gives it to the right one.
fn reply(updates: &UnboundedSender<Update>, key: Option<(String, String)>, update: Update) {
    let _ = updates.send(match key {
        Some(key) => Update::For(key, Box::new(update)),
        None => update,
    });
}

async fn load_projects(
    client: &HermesClient,
    gateway: &str,
    profile: &str,
) -> Result<Projects, String> {
    let tree = client
        .project_tree(gateway.into(), Some(profile.into()))
        .await
        .map_err(error_message)?;
    // The tree leaves archived projects and folder lists out; without this list the tab still
    // shows the tree.
    let stored = client
        .list_projects(gateway.into(), Some(profile.into()))
        .await
        .unwrap_or_default();
    Ok(Projects { tree, stored })
}

/// Applies one project change; the answer is the notice to show.
async fn edit_project(
    client: &HermesClient,
    gateway: &str,
    profile: &str,
    edit: ProjectEdit,
) -> Result<String, String> {
    let (gateway, profile) = (gateway.to_owned(), Some(profile.to_owned()));
    let notice = match edit {
        ProjectEdit::Create {
            name,
            folder,
            make_active,
        } => {
            client
                .create_project(gateway, profile, name.clone(), folder, make_active)
                .await
                .map_err(error_message)?;
            format!("Created the project {name}.")
        }
        ProjectEdit::Rename { id, name } => {
            client
                .rename_project(gateway, profile, id, name.clone())
                .await
                .map_err(error_message)?;
            format!("Renamed the project to {name}.")
        }
        ProjectEdit::AddFolder { id, path } => {
            client
                .add_project_folder(gateway, profile, id, path.clone(), false)
                .await
                .map_err(error_message)?;
            format!("Added {path}.")
        }
        ProjectEdit::RemoveFolder { id, path } => {
            client
                .remove_project_folder(gateway, profile, id, path.clone())
                .await
                .map_err(error_message)?;
            format!("Removed {path} from the project.")
        }
        ProjectEdit::MakePrimary { id, path } => {
            client
                .set_project_primary_folder(gateway, profile, id, path.clone())
                .await
                .map_err(error_message)?;
            format!("{path} is now the project's main folder.")
        }
        ProjectEdit::Archive { id, archived } => {
            client
                .set_project_archived(gateway, profile, id, archived)
                .await
                .map_err(error_message)?;
            if archived {
                "Project archived.".into()
            } else {
                "Project restored.".into()
            }
        }
        ProjectEdit::Delete { id } => {
            client
                .delete_project(gateway, profile, id)
                .await
                .map_err(error_message)?;
            "Project deleted. Its chats stay, outside any project.".into()
        }
        ProjectEdit::SetActive(id) => {
            let cleared = id.is_none();
            client
                .set_active_project(gateway, profile, id)
                .await
                .map_err(error_message)?;
            if cleared {
                "No project is active.".into()
            } else {
                "Active project set.".into()
            }
        }
    };
    Ok(notice)
}

/// Every archived chat of the given profiles, newest activity first.
async fn archived(
    client: &HermesClient,
    gateway: String,
    profiles: Vec<String>,
) -> Result<Vec<SessionSummary>, String> {
    let mut rows = Vec::new();
    let mut last_error = None;
    let mut loaded = false;
    for profile in profiles {
        match client.archived_sessions(gateway.clone(), profile).await {
            Ok(found) => {
                loaded = true;
                rows.extend(found);
            }
            Err(error) => last_error = Some(error_message(error)),
        }
    }
    if !loaded && let Some(error) = last_error {
        return Err(error);
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at.or(row.started_at)));
    Ok(rows)
}

async fn search_profiles(
    client: &HermesClient,
    gateway: String,
    profiles: Vec<String>,
    query: String,
) -> Result<Vec<SessionSearchHit>, String> {
    let profiles = if profiles.is_empty() {
        vec![None]
    } else {
        profiles.into_iter().map(Some).collect()
    };
    let mut entries = Vec::new();
    let mut last_error = None;
    let mut loaded = false;
    for profile in profiles {
        match client
            .search_sessions(gateway.clone(), profile, query.clone(), 30)
            .await
        {
            Ok(hits) => {
                loaded = true;
                entries.extend(hits);
            }
            Err(error) => last_error = Some(error_message(error)),
        }
    }
    if !loaded && let Some(error) = last_error {
        return Err(error);
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_active.or(entry.started_at)));
    let mut seen = std::collections::HashSet::new();
    entries.retain(|entry| seen.insert((entry.profile.clone(), entry.session_id.clone())));
    entries.truncate(30);
    Ok(entries)
}

fn error_message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

async fn run_kanban_write(
    client: &HermesClient,
    req: &KanbanWriteRequest,
) -> Result<KanbanWriteOutcome, HermesError> {
    let (gw, board) = (req.gateway.clone(), req.board.clone());
    match &req.op {
        KanbanWriteOp::CreateTask { task } => client.kanban_create_task(gw, board, task.clone()).await.map(KanbanWriteOutcome::Created),
        KanbanWriteOp::AddComment { task_id, body } => client.kanban_add_comment(gw, task_id.clone(), board, body.clone()).await.map(|()| KanbanWriteOutcome::Done),
        KanbanWriteOp::Unblock { task_id } => client.kanban_unblock_task(gw, task_id.clone(), board).await.map(|()| KanbanWriteOutcome::Done),
        KanbanWriteOp::ApproveCheck { task_id } => client.kanban_task(gw, task_id.clone(), board).await.map(|d| KanbanWriteOutcome::ApproveChecked(Box::new(d))),
        KanbanWriteOp::Approve { task_id } => client.kanban_approve_task(gw, task_id.clone(), board).await.map(|()| KanbanWriteOutcome::Done),
        KanbanWriteOp::ReplyAndResume { task_id, body } => client.kanban_reply_and_resume(gw, task_id.clone(), board, body.clone()).await.map(KanbanWriteOutcome::Reply),
        KanbanWriteOp::RequestChanges { task_id, body } => client.kanban_request_changes(gw, task_id.clone(), board, body.clone()).await.map(KanbanWriteOutcome::Reply),
        KanbanWriteOp::Reassign { task_id, assignee, reclaim_first } => {
            client.kanban_reassign_task(gw, task_id.clone(), board, assignee.clone(), *reclaim_first).await.map(|()| KanbanWriteOutcome::Done)
        }
        KanbanWriteOp::Reclaim { task_id } => client.kanban_reclaim_task(gw, task_id.clone(), board).await.map(|()| KanbanWriteOutcome::Done),
        KanbanWriteOp::Specify { task_id } => client.kanban_specify_task(gw, task_id.clone(), board).await.map(KanbanWriteOutcome::Aux),
        KanbanWriteOp::Decompose { task_id } => client.kanban_decompose_task(gw, task_id.clone(), board).await.map(KanbanWriteOutcome::Aux),
        KanbanWriteOp::Dispatch { .. } => client.kanban_dispatch(gw, board).await.map(KanbanWriteOutcome::Dispatched),
        KanbanWriteOp::Delete { task_id } => client.kanban_delete_task(gw, task_id.clone(), board).await.map(|()| KanbanWriteOutcome::Done),
    }
}

fn classify_kanban_error(error: HermesError) -> KanbanError {
    match error {
        HermesError::Rpc { code: 404, message } => KanbanError::NotFound(message),
        HermesError::Rpc { code: 409, message } => KanbanError::Conflict(message),
        HermesError::Rpc { code, message } => {
            KanbanError::Other(if message.trim().is_empty() { format!("HTTP {code}") } else { message })
        }
        HermesError::Timeout { .. } => KanbanError::Timeout(error.to_string()),
        other => KanbanError::Other(other.to_string()),
    }
}

fn classify_preview_read_error(error: HermesError) -> PreviewReadError {
    match error {
        HermesError::Rpc { code: 404, message } => PreviewReadError::NotFound(message),
        HermesError::Rpc { code: 403, message } => PreviewReadError::Forbidden(message),
        HermesError::Rpc { code: 413, message } => PreviewReadError::TooLarge(message),
        HermesError::InvalidConfig { message } => PreviewReadError::Forbidden(message),
        HermesError::Unavailable { message } => {
            if message.contains("16 MB") {
                PreviewReadError::TooLarge(message)
            } else if message.contains("outside the session's folder") {
                PreviewReadError::Forbidden(message)
            } else {
                PreviewReadError::Unavailable(message)
            }
        }
        HermesError::NotConnected => {
            PreviewReadError::Unavailable("Not connected to the gateway.".into())
        }
        other => PreviewReadError::Other(other.to_string()),
    }
}
