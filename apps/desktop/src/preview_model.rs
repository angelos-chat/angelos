//! Pure, GPUI-free Preview pane model and controller state machine: tab routing, ownership
//! fencing, unified per-tab `/api/fs/stat` watch & baseline state, file classification, MIME
//! mapping, composer generated-files row extraction, and Markdown preview-link classification.
//!
//! Compiled in both `apps/desktop` and `apps/desktop/portable` so all logic is unit-tested on Linux.

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
};

pub use hermes_core::{FilePreviewKind, PreviewRoot, PreviewStatDecision, choose_file_root};
use hermes_core::{
    ArtifactKind, GatewayConfig, PreviewLinkAccess, PreviewTarget,
    artifacts::link_identity, artifacts_in_messages_with_file_provenance,
    classify_file_preview as core_classify_file_preview, is_loopback_http_url,
    is_reserved_gateway_web_url,
    models::{ProjectInfo, ProjectNode, TranscriptMessage},
    p2p_default_forward_ports_label, percent_decode_strict, preview_content_type,
    preview_file_extension, preview_forwarded_url, preview_link_access, preview_scheme_origin,
    preview_scheme_relative_path, preview_stat_decision, resolve_preview_file_target,
    resolve_preview_target, select_preview_project_folders,
};

/// Base `/api/fs/stat` poll cadence for the visible file tab (matches Hermes Desktop).
pub const STAT_POLL_BASE_MS: u64 = 1_500;
/// Maximum backoff interval on transient stat errors.
pub const STAT_POLL_MAX_MS: u64 = 15_000;
/// Maximum concurrent `angelos-preview://` asset reads per tab.
pub const MAX_CONCURRENT_SCHEME_READS: usize = 8;
/// Maximum cumulative bytes served to a single file preview load (HTML + subresources).
pub const MAX_LOAD_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum open tabs per chat's preview pane.
pub const MAX_PREVIEW_TABS: usize = 12;
/// Maximum generated-file chips retained per chat (the strip shows up to `MAX_STRIP_CHIPS`;
/// the rest live behind "+N more").
pub const MAX_COMPOSER_ARTIFACTS: usize = 24;
/// Maximum chips shown inline in the quiet preview strip (fewer when narrow).
pub const MAX_STRIP_CHIPS: usize = 4;
/// Maximum string length kept when extracting path/URL fields from live `ToolStart` arguments.
const MAX_TOOL_ARG_FIELD_BYTES: usize = 4_096;

pub type ChatKey = (String, String);

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

fn next_tab_id() -> u64 {
    NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

// MARK: - Ownership identity (one mechanism for WebView events, source reads, and stat/baseline)

/// Full ownership identity captured at dispatch for every async Preview operation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PreviewOwner {
    pub gateway: String,
    pub profile: String,
    pub session: String,
    pub tab_id: u64,
    pub generation: u64,
}

impl PreviewOwner {
    pub fn chat_key(&self) -> ChatKey {
        (self.gateway.clone(), self.session.clone())
    }

    pub fn same_chat(&self, ctx: &PreviewContext) -> bool {
        self.gateway == ctx.gateway.id && self.profile == ctx.profile && self.session == ctx.session
    }
}

/// Session and gateway context for `Tab::Preview`. Unlike `workspace::Target`, this does NOT
/// require `chat.cwd` (D7), so URL previews and absolute gateway paths work before `cwd` is known.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewContext {
    pub gateway: GatewayConfig,
    pub session: String,
    pub profile: String,
    pub cwd: Option<String>,
    pub project_folders: Vec<String>,
    pub profile_homes: Vec<String>,
    /// All configured gateways (for reserving their API/dashboard ports and origins in web tabs).
    pub all_gateways: Vec<GatewayConfig>,
    /// Runtime-discovered API / local SSH tunnel ports reserved from web preview tabs.
    pub discovered_ports: Vec<u16>,
    pub connected: bool,
}

impl PreviewContext {
    pub fn key(&self) -> ChatKey {
        (self.gateway.id.clone(), self.session.clone())
    }

    pub fn is_live(&self) -> bool {
        self.connected && !self.gateway.paused
    }

    fn owner(&self, tab_id: u64, generation: u64) -> PreviewOwner {
        PreviewOwner {
            gateway: self.gateway.id.clone(),
            profile: self.profile.clone(),
            session: self.session.clone(),
            tab_id,
            generation,
        }
    }
}

/// Selects safe project folders for a chat, returning empty whenever the chat belongs to a
/// non-active gateway (so `choose_file_root` stays in `ExactFile` mode) and delegating the
/// folder selection to `hermes_core::select_preview_project_folders` (D4 / agy B3).
pub fn select_project_folders(
    active_gateway: Option<&str>,
    chat_gateway: &str,
    nodes: &[ProjectNode],
    stored: &[ProjectInfo],
    session_id: &str,
    cwd: Option<&str>,
    profile_homes: &[String],
) -> Vec<String> {
    if active_gateway != Some(chat_gateway) {
        return Vec::new();
    }
    select_preview_project_folders(
        nodes.to_vec(),
        stored.to_vec(),
        session_id.to_owned(),
        cwd.map(str::to_owned),
        profile_homes.to_vec(),
    )
}

// MARK: - File classification, MIME & per-load budget (D4, D8)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewMode {
    Preview,
    Source,
}

pub fn file_extension(path: &str) -> Option<String> {
    preview_file_extension(path)
}

/// D8: Markdown/HTML/SVG/images/PDF default to Preview; other text defaults to Source.
pub fn classify_file_preview(path: &str) -> FilePreviewKind {
    core_classify_file_preview(path.to_owned())
}

/// Whether a remote file card or Files-pane entry can open in Preview.
pub fn is_previewable_card_file(path: &str) -> bool {
    !matches!(classify_file_preview(path), FilePreviewKind::SourceOnly)
}

/// `Content-Type` header for an `angelos-preview://` response, delegating to core.
pub fn scheme_content_type(path: &str, gateway_mime: &str) -> String {
    preview_content_type(path.to_owned(), gateway_mime.to_owned()).header_value
}

/// Caps total bytes delivered across HTML + subresources for one preview load.
#[derive(Debug)]
pub struct LoadBudget {
    used: AtomicU64,
    limit: u64,
}

impl LoadBudget {
    pub fn new(limit: u64) -> Self {
        Self { used: AtomicU64::new(0), limit }
    }

    pub fn try_charge(&self, bytes: u64) -> bool {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |cur| {
                cur.checked_add(bytes).filter(|&next| next <= self.limit)
            })
            .is_ok()
    }
}

// MARK: - Unified per-tab `/api/fs/stat` watch & baseline state (D6)

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadedStamp {
    /// No baseline captured yet for the pending load.
    Missing,
    /// Baseline stat failed transiently before load; the first successful stat triggers a reload
    /// so no edit in that window is ever missed.
    MissedBaseline,
    /// Stamp captured for the currently loaded document.
    Known(String),
}

/// Per-tab stat-watch and baseline-before-read state machine (D6).
/// Stamps live inside each tab so switching tabs preserves the loaded stamp; single-in-flight
/// fencing lives on `PreviewState::active_stat_owner` so it can never wedge out of sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabWatch {
    pub stamp: LoadedStamp,
    pub needs_baseline: bool,
    pub backoff_ms: u64,
}

impl TabWatch {
    pub fn new() -> Self {
        Self { stamp: LoadedStamp::Missing, needs_baseline: true, backoff_ms: STAT_POLL_BASE_MS }
    }

    pub fn prepare_baseline(&mut self) {
        self.stamp = LoadedStamp::Missing;
        self.needs_baseline = true;
        self.backoff_ms = STAT_POLL_BASE_MS;
    }

    pub fn follow_navigated(&mut self) {
        self.stamp = LoadedStamp::Missing;
        self.needs_baseline = false;
        self.backoff_ms = STAT_POLL_BASE_MS;
    }

    fn on_ok(&mut self, stamp: String) -> PreviewStatDecision {
        self.backoff_ms = STAT_POLL_BASE_MS;
        self.needs_baseline = false;
        let (prev, missed) = match &self.stamp {
            LoadedStamp::Missing => (None, false),
            LoadedStamp::MissedBaseline => (None, true),
            LoadedStamp::Known(prev) => (Some(prev.clone()), false),
        };
        let decision = preview_stat_decision(prev, missed, stamp.clone());
        self.stamp = LoadedStamp::Known(stamp);
        decision
    }

    fn on_err(&mut self, unsupported_route: bool) -> bool {
        let settled_baseline = std::mem::take(&mut self.needs_baseline);
        if !unsupported_route {
            if settled_baseline && matches!(self.stamp, LoadedStamp::Missing) {
                self.stamp = LoadedStamp::MissedBaseline;
            }
            self.backoff_ms = self.backoff_ms.saturating_mul(2).min(STAT_POLL_MAX_MS);
        }
        settled_baseline
    }
}

// MARK: - Tab model (D1, D7, D8, D9)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewProvenance {
    /// Address bar or agent `preview.open`: accepts web URLs and gateway paths.
    Address,
    /// File card, artifact chip, Markdown file link, or Files pane: always a gateway file path.
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewSource {
    pub text: String,
    pub language: String,
    pub truncated: bool,
    pub binary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageAction {
    OpenInBrowser(String),
    CopyUrl(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardState {
    /// Needs a `forward_preview` pre-flight & local listener before `WKWebView` can load.
    Pending,
    /// `forward_preview` succeeded: load `load_url` confined to `origin` (`http://127.0.0.1:<local>`).
    Ready {
        local_port: u16,
        load_url: String,
        origin: String,
    },
    /// `forward_preview` failed (error message is in `PreviewTab::error`).
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewTabKind {
    File {
        path: String,
        root: PreviewRoot,
        token: String,
        kind: FilePreviewKind,
        mode: PreviewMode,
    },
    Web {
        url: String,
        origin: String,
        current_url: String,
        /// Gateway-host loopback port forwarded over P2P (`None` for direct/public web pages).
        forward_port: Option<u16>,
        forward: Option<ForwardState>,
    },
    /// Non-webview informational card (deferred SSH forward, unreachable loopback, reserved
    /// gateway port, plain-http external offer, or unsupported target).
    Message {
        address: String,
        title: String,
        body: String,
        action: Option<MessageAction>,
    },
}

impl PreviewTabKind {
    fn message(address: String, title: &str, body: impl Into<String>, action: Option<MessageAction>) -> Self {
        Self::Message { address, title: title.into(), body: body.into(), action }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewTab {
    pub id: u64,
    pub source: String,
    pub dedupe_key: String,
    pub label: String,
    pub kind: PreviewTabKind,
    pub generation: u64,
    pub watch: Option<TabWatch>,
    pub web_can_go_back: bool,
    pub web_can_go_forward: bool,
    pub loading: bool,
    pub crashed: bool,
    pub error: Option<String>,
    pub source_data: Option<PreviewSource>,
    pub source_error: Option<String>,
}

impl PreviewTab {
    /// Logical gateway path or URL displayed in the browser bar and copied by Copy.
    /// Never exposes the internal `angelos-preview://<token>` authority.
    pub fn display_address(&self) -> &str {
        match &self.kind {
            PreviewTabKind::File { path, .. } => path,
            PreviewTabKind::Web { current_url, .. } => current_url,
            PreviewTabKind::Message { address, .. } => address,
        }
    }

    pub fn is_markdown(&self) -> bool {
        matches!(self.kind, PreviewTabKind::File { kind: FilePreviewKind::Markdown, .. })
    }

    pub fn can_toggle_source(&self) -> bool {
        matches!(&self.kind, PreviewTabKind::File { kind: FilePreviewKind::WebDocument, .. })
            || (self.is_markdown() && !self.source_data.as_ref().is_some_and(|s| s.truncated))
    }

    pub fn shows_source(&self) -> bool {
        matches!(&self.kind, PreviewTabKind::File { mode: PreviewMode::Source, .. })
    }

    pub fn uses_webview(&self) -> bool {
        match &self.kind {
            PreviewTabKind::Web { .. } => true,
            PreviewTabKind::File { mode, .. } => !self.is_markdown() && *mode == PreviewMode::Preview,
            PreviewTabKind::Message { .. } => false,
        }
    }

    pub fn is_file(&self) -> bool {
        matches!(&self.kind, PreviewTabKind::File { .. })
    }

    pub fn file_watch_target(&self) -> Option<(&str, &str)> {
        match &self.kind {
            PreviewTabKind::File { path, root, .. } => Some((root.confine_root(), path.as_str())),
            _ => None,
        }
    }

    pub fn needs_baseline(&self) -> bool {
        self.watch.as_ref().is_some_and(|w| w.needs_baseline)
    }

    pub fn needs_forward(&self) -> Option<u16> {
        match &self.kind {
            PreviewTabKind::Web {
                forward_port: Some(port),
                forward: Some(ForwardState::Pending),
                ..
            } => Some(*port),
            _ => None,
        }
    }

    pub fn forward_port(&self) -> Option<u16> {
        match &self.kind {
            PreviewTabKind::Web { forward_port, .. } => *forward_port,
            _ => None,
        }
    }

    pub fn origin(&self) -> Option<String> {
        match &self.kind {
            PreviewTabKind::File { token, .. } => preview_scheme_origin(token),
            PreviewTabKind::Web { origin, forward, .. } => match forward {
                None => Some(origin.clone()),
                Some(ForwardState::Ready { origin, .. }) => Some(origin.clone()),
                Some(ForwardState::Pending | ForwardState::Failed) => None,
            },
            PreviewTabKind::Message { .. } => None,
        }
    }

    /// URL passed to `WKWebView::loadRequest` on initial load and reload.
    pub fn webview_load_url(&self) -> Option<String> {
        match &self.kind {
            PreviewTabKind::File { root, token, .. } => root.entry_scheme_url(token),
            PreviewTabKind::Web { current_url, forward, .. } => match forward {
                None => Some(current_url.clone()),
                Some(ForwardState::Ready { load_url, .. }) => Some(load_url.clone()),
                Some(ForwardState::Pending | ForwardState::Failed) => None,
            },
            PreviewTabKind::Message { .. } => None,
        }
    }

    pub fn can_go_back(&self) -> bool { self.uses_webview() && self.web_can_go_back }
    pub fn can_go_forward(&self) -> bool { self.uses_webview() && self.web_can_go_forward }

    fn reset_for_reload(&mut self) {
        let should_reforward = self.crashed || self.error.is_some();
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        self.crashed = false;
        self.error = None;
        self.source_data = None;
        self.source_error = None;
        if let PreviewTabKind::Web { forward: Some(state), .. } = &mut self.kind
            && (should_reforward || !matches!(state, ForwardState::Ready { .. }))
        {
            *state = ForwardState::Pending;
        }
    }

    fn load_ready(&self, ctx: &PreviewContext) -> LoadReady {
        LoadReady {
            owner: ctx.owner(self.id, self.generation),
            shows_source: self.shows_source() || self.is_markdown(),
            load_url: self.webview_load_url(),
        }
    }
}

fn filename_label(path: &str) -> String {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path).to_owned()
}

fn strip_http_scheme(url: &str) -> String {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/')
        .to_owned()
}

fn tab_label(explicit: Option<&str>, kind: &PreviewTabKind, raw: &str) -> String {
    if let Some(label) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return label.to_owned();
    }
    match kind {
        PreviewTabKind::File { path, .. } => filename_label(path),
        PreviewTabKind::Web { url, .. } => strip_http_scheme(url),
        PreviewTabKind::Message { address, .. } => {
            if address.starts_with("http://") || address.starts_with("https://") {
                strip_http_scheme(address)
            } else {
                raw.trim().to_owned()
            }
        }
    }
}

fn build_kind(
    raw: &str,
    provenance: PreviewProvenance,
    ctx: &PreviewContext,
    token_fn: impl FnOnce() -> String,
) -> (PreviewTabKind, String) {
    let resolved = match provenance {
        PreviewProvenance::File => resolve_preview_file_target(raw.to_owned(), ctx.cwd.clone()),
        PreviewProvenance::Address => {
            resolve_preview_target(raw.to_owned(), ctx.cwd.clone(), ctx.gateway.clone())
        }
    };
    match resolved {
        PreviewTarget::File { path } => {
            let Some(root) = choose_file_root(&path, &ctx.project_folders, &ctx.profile_homes) else {
                let target = raw.trim().to_owned();
                let dedupe = format!("msg:{target}");
                return (PreviewTabKind::message(target, "Cannot preview target", "This path cannot be opened in Preview.", None), dedupe);
            };
            let kind = classify_file_preview(&path);
            let mode = match kind {
                FilePreviewKind::SourceOnly => PreviewMode::Source,
                _ => PreviewMode::Preview,
            };
            let dedupe = format!("file:{path}");
            (PreviewTabKind::File { path, root, token: token_fn(), kind, mode }, dedupe)
        }
        PreviewTarget::Web { url, origin, forward_port } => {
            let dedupe = format!("web:{}", url.trim_end_matches('/'));
            // Check the ORIGINAL target against reserved gateway API/dashboard ports first (D6).
            let mut gateways = ctx.all_gateways.clone();
            if !gateways.iter().any(|g| g.id == ctx.gateway.id) {
                gateways.push(ctx.gateway.clone());
            }
            if is_reserved_gateway_web_url(url.clone(), gateways, ctx.discovered_ports.clone()) {
                return (
                    PreviewTabKind::message(
                        url,
                        "Cannot preview gateway port",
                        "This address is a Hermes gateway API/dashboard port and cannot be opened inside Preview.",
                        None,
                    ),
                    dedupe,
                );
            }
            match forward_port {
                None => (
                    PreviewTabKind::Web {
                        current_url: url.clone(),
                        url,
                        origin,
                        forward_port: None,
                        forward: None,
                    },
                    dedupe,
                ),
                Some(port) if ctx.gateway.is_p2p() => (
                    PreviewTabKind::Web {
                        current_url: url.clone(),
                        url,
                        origin,
                        forward_port: Some(port),
                        forward: Some(ForwardState::Pending),
                    },
                    dedupe,
                ),
                Some(port) => {
                    // Desktop SSH uses an external OpenSSH ControlMaster tunnel (out of scope, D1).
                    let body = format!(
                        "This page is on the gateway host's loopback (port {port}). SSH port forwarding on desktop is planned for the next update."
                    );
                    (
                        PreviewTabKind::message(
                            url.clone(),
                            "Preview unavailable",
                            body,
                            Some(MessageAction::CopyUrl(url)),
                        ),
                        dedupe,
                    )
                }
            }
        }
        PreviewTarget::Unreachable { url, reason } => {
            let dedupe = format!("web:{}", url.trim_end_matches('/'));
            (PreviewTabKind::message(url.clone(), "Preview unavailable", reason, Some(MessageAction::CopyUrl(url))), dedupe)
        }
        PreviewTarget::External { url, reason } => {
            let dedupe = format!("web:{}", url.trim_end_matches('/'));
            (PreviewTabKind::message(url.clone(), "Open in Browser", reason, Some(MessageAction::OpenInBrowser(url))), dedupe)
        }
        PreviewTarget::Unsupported { target, reason } => {
            let dedupe = format!("msg:{target}");
            (PreviewTabKind::message(target, "Cannot preview target", reason, None), dedupe)
        }
    }
}

/// Per-chat Preview tab list (deduped, bounded, with globally unique tab IDs).
#[derive(Clone, Debug, Default)]
pub struct PreviewTabs {
    tabs: Vec<PreviewTab>,
    selected: Option<u64>,
}

impl PreviewTabs {
    pub fn tabs(&self) -> &[PreviewTab] { &self.tabs }
    pub fn selected_id(&self) -> Option<u64> { self.selected }
    pub fn selected(&self) -> Option<&PreviewTab> { let id = self.selected?; self.tabs.iter().find(|t| t.id == id) }
    pub fn selected_mut(&mut self) -> Option<&mut PreviewTab> { let id = self.selected?; self.tabs.iter_mut().find(|t| t.id == id) }
    #[cfg(test)]
    pub fn by_id(&self, id: u64) -> Option<&PreviewTab> { self.tabs.iter().find(|t| t.id == id) }
    pub fn by_id_mut(&mut self, id: u64) -> Option<&mut PreviewTab> { self.tabs.iter_mut().find(|t| t.id == id) }

    pub fn select(&mut self, id: u64) -> bool {
        self.tabs.iter().any(|t| t.id == id).then(|| self.selected = Some(id)).is_some()
    }

    /// Opens or focuses a tab for `raw`, returning `(tab_id, evicted_id, rebuild)`.
    pub fn open(
        &mut self,
        raw: &str,
        label: Option<&str>,
        provenance: PreviewProvenance,
        ctx: &PreviewContext,
        token_fn: impl FnOnce() -> String,
    ) -> (u64, Option<u64>, bool) {
        let trimmed = raw.trim();
        let (kind, dedupe_key) = build_kind(trimmed, provenance, ctx, token_fn);
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.dedupe_key == dedupe_key) {
            let mut rebuild = false;
            match (&mut existing.kind, &kind) {
                (PreviewTabKind::File { root: cur, .. }, PreviewTabKind::File { root: new, .. }) => {
                    if cur != new {
                        *cur = new.clone();
                        existing.reset_for_reload();
                        if let Some(w) = &mut existing.watch {
                            w.prepare_baseline();
                        }
                        rebuild = true;
                    }
                }
                (
                    PreviewTabKind::Web { forward: Some(cur), .. },
                    PreviewTabKind::Web { forward: Some(ForwardState::Pending), .. },
                ) => {
                    if matches!(cur, ForwardState::Failed) {
                        *cur = ForwardState::Pending;
                        existing.reset_for_reload();
                        rebuild = true;
                    }
                }
                (PreviewTabKind::Web { .. }, PreviewTabKind::Web { .. }) => {}
                (cur, new) if cur != new => {
                    *cur = new.clone();
                    existing.watch = matches!(cur, PreviewTabKind::File { .. }).then(TabWatch::new);
                    existing.reset_for_reload();
                    existing.web_can_go_back = false;
                    existing.web_can_go_forward = false;
                    rebuild = true;
                }
                _ => {}
            }
            if let Some(explicit) = label.map(str::trim).filter(|s| !s.is_empty()) {
                existing.label = explicit.to_owned();
            }
            let id = existing.id;
            self.selected = Some(id);
            return (id, None, rebuild);
        }
        let id = next_tab_id();
        let watch = matches!(&kind, PreviewTabKind::File { .. }).then(TabWatch::new);
        let tab = PreviewTab {
            id,
            source: trimmed.to_owned(),
            dedupe_key,
            label: tab_label(label, &kind, trimmed),
            kind,
            generation: 1,
            watch,
            web_can_go_back: false,
            web_can_go_forward: false,
            loading: false,
            crashed: false,
            error: None,
            source_data: None,
            source_error: None,
        };
        let evicted = (self.tabs.len() >= MAX_PREVIEW_TABS)
            .then(|| self.tabs.iter().position(|t| Some(t.id) != self.selected).map(|i| self.tabs.remove(i).id))
            .flatten();
        self.tabs.push(tab);
        self.selected = Some(id);
        (id, evicted, false)
    }

    /// Replaces the selected tab's target when the user submits a new address in the URL bar, or
    /// opens a new tab if none is selected. Returns `(tab_id, evicted)`.
    pub fn navigate_selected(
        &mut self,
        raw: &str,
        ctx: &PreviewContext,
        token_fn: impl FnOnce() -> String,
    ) -> (u64, Option<u64>) {
        let Some(id) = self.selected else {
            let (id, evicted, _) = self.open(raw, None, PreviewProvenance::Address, ctx, token_fn);
            return (id, evicted);
        };
        let trimmed = raw.trim();
        let (kind, dedupe_key) = build_kind(trimmed, PreviewProvenance::Address, ctx, token_fn);
        let watch = matches!(&kind, PreviewTabKind::File { .. }).then(TabWatch::new);
        if let Some(tab) = self.by_id_mut(id) {
            tab.source = trimmed.to_owned();
            tab.dedupe_key = dedupe_key;
            tab.label = tab_label(None, &kind, trimmed);
            tab.kind = kind;
            tab.watch = watch;
            tab.reset_for_reload();
            tab.web_can_go_back = false;
            tab.web_can_go_forward = false;
        }
        (id, None)
    }

    /// Reconciles every open file tab's `PreviewRoot` when projects load or change, returning the
    /// IDs of tabs whose binding changed (and whose WebViews must be rebuilt).
    pub fn reconcile_roots(&mut self, project_folders: &[String], profile_homes: &[String]) -> Vec<u64> {
        let mut changed = Vec::new();
        for tab in &mut self.tabs {
            if let PreviewTabKind::File { path, root, .. } = &mut tab.kind
                && let Some(new_root) = choose_file_root(path, project_folders, profile_homes)
                && *root != new_root
            {
                *root = new_root;
                tab.reset_for_reload();
                if let Some(w) = &mut tab.watch {
                    w.prepare_baseline();
                }
                changed.push(tab.id);
            }
        }
        changed
    }

    pub fn set_mode(&mut self, id: u64, mode: PreviewMode) -> bool {
        if let Some(tab) = self.by_id_mut(id)
            && tab.can_toggle_source()
            && let PreviewTabKind::File { mode: cur, .. } = &mut tab.kind
            && *cur != mode
        {
            *cur = mode;
            return true;
        }
        false
    }

    pub fn close(&mut self, id: u64) -> bool {
        let before = self.tabs.len();
        self.tabs.retain(|t| t.id != id);
        if self.tabs.len() == before {
            return false;
        }
        if self.selected == Some(id) {
            self.selected = self.tabs.last().map(|t| t.id);
        }
        true
    }

    pub fn close_matching(&mut self, matching_url: &str) -> Vec<u64> {
        let needle = matching_url.trim();
        let needle_trimmed = needle.trim_end_matches('/');
        let gone: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| {
                needle.is_empty()
                    || tab.source == needle
                    || tab.display_address() == needle
                    || tab.display_address().trim_end_matches('/') == needle_trimmed
            })
            .map(|tab| tab.id)
            .collect();
        for id in &gone {
            self.close(*id);
        }
        gone
    }
}

// MARK: - Portable controller state machine

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebViewEventKind {
    Started,
    Finished { url: Option<String>, title: Option<String>, can_go_back: bool, can_go_forward: bool },
    Failed { message: String },
    OpenExternal { url: String },
    DownloadBlocked,
    ProcessTerminated,
    SchemeError { is_entry: bool, message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRequest {
    pub owner: PreviewOwner,
    pub root: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardRequest {
    pub owner: PreviewOwner,
    pub remote_port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadReady {
    pub owner: PreviewOwner,
    pub shows_source: bool,
    pub load_url: Option<String>,
}

/// Unified side-effect plan returned by every `PreviewState` transition so `PreviewPane` has one
/// single `apply(fx)` path for teardown, cancellation, URL sync, watch polling, and reloads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewEffects {
    pub teardown_all: bool,
    pub teardown_tabs: Vec<(ChatKey, u64)>,
    pub drop_webviews_gateway: Option<String>,
    pub drop_webviews_chat: Option<ChatKey>,
    pub cancel_stat: bool,
    pub cancel_source: bool,
    pub cancel_forward: bool,
    pub release_forwards: Vec<(String, u16)>,
    pub drop_forwards_gateway: Option<String>,
    pub stop_poll: bool,
    pub reset_url_cache: bool,
    pub sync_url: bool,
    pub prepare_and_watch: bool,
    pub reconcile_stat: bool,
    pub sync_poll: bool,
    pub open_external: Option<String>,
    pub load: Option<LoadReady>,
    pub changed: bool,
}

/// Pure, portable state machine for the Preview pane controller.
#[derive(Clone, Debug, Default)]
pub struct PreviewState {
    pub tabs: HashMap<ChatKey, PreviewTabs>,
    pub ctx: Option<PreviewContext>,
    pub pane_visible: bool,
    pub window_active: bool,
    pub notice: String,
    pub stat_unsupported_gateways: HashSet<String>,
    active_stat_owner: Option<PreviewOwner>,
    active_source_owner: Option<PreviewOwner>,
    active_forward_owner: Option<PreviewOwner>,
}

impl PreviewState {
    pub fn current_chat_key(&self) -> Option<ChatKey> { self.ctx.as_ref().map(PreviewContext::key) }
    pub fn current_selected_tab(&self) -> Option<&PreviewTab> { self.tabs.get(&self.current_chat_key()?)?.selected() }

    pub fn current_selected_owner(&self) -> Option<PreviewOwner> {
        let ctx = self.ctx.as_ref()?;
        let tab = self.current_selected_tab()?;
        Some(ctx.owner(tab.id, tab.generation))
    }

    pub fn poll_interval_ms(&self) -> u64 {
        self.current_selected_tab()
            .and_then(|t| t.watch.as_ref())
            .map_or(STAT_POLL_BASE_MS, |w| w.backoff_ms)
    }

    pub fn can_run_poll_timer(&self) -> bool {
        self.ctx.as_ref().is_some_and(|ctx| {
            self.pane_visible
                && self.window_active
                && ctx.is_live()
                && !self.stat_unsupported_gateways.contains(&ctx.gateway.id)
                && self.current_selected_tab().is_some_and(PreviewTab::is_file)
        })
    }

    fn selected_needs_reconcile(&self) -> bool {
        self.current_selected_tab().is_some_and(|t| t.is_file() && !t.needs_baseline())
    }

    fn cancel_pending(&mut self, fx: &mut PreviewEffects) {
        self.active_stat_owner = None;
        self.active_source_owner = None;
        self.active_forward_owner = None;
        fx.cancel_stat = true;
        fx.cancel_source = true;
        fx.cancel_forward = true;
    }

    pub fn forwarded_ports_for_gateway(&self, gateway: &str) -> HashSet<u16> {
        let mut ports = HashSet::new();
        for (key, tabs) in &self.tabs {
            if key.0 != gateway {
                continue;
            }
            for tab in tabs.tabs() {
                if let Some(port) = tab.forward_port() {
                    ports.insert(port);
                }
            }
        }
        ports
    }

    fn collect_released_ports(&self, gateway: &str, before: HashSet<u16>, fx: &mut PreviewEffects) {
        let after = self.forwarded_ports_for_gateway(gateway);
        let mut released: Vec<u16> = before.difference(&after).copied().collect();
        released.sort_unstable();
        for port in released {
            fx.release_forwards.push((gateway.to_owned(), port));
        }
    }

    fn reset_forwards_for_gateway(&mut self, gateway: &str) {
        for (key, tabs) in &mut self.tabs {
            if key.0 != gateway {
                continue;
            }
            for tab in &mut tabs.tabs {
                if let PreviewTabKind::Web {
                    url,
                    current_url,
                    forward: Some(state),
                    ..
                } = &mut tab.kind
                {
                    *state = ForwardState::Pending;
                    *current_url = url.clone();
                    tab.loading = false;
                    tab.error = None;
                }
            }
        }
    }

    /// Retires cached P2P forward leases and resets forwarded tabs on `gateway` after a pause,
    /// disconnect, or reconnect, even when `gateway` is not currently displayed in the pane.
    pub fn invalidate_gateway_forwards(&mut self, gateway: &str) -> PreviewEffects {
        self.reset_forwards_for_gateway(gateway);
        let mut fx = PreviewEffects {
            drop_forwards_gateway: Some(gateway.to_owned()),
            drop_webviews_gateway: Some(gateway.to_owned()),
            changed: true,
            ..Default::default()
        };
        if self.active_forward_owner.as_ref().is_some_and(|o| o.gateway == gateway) {
            self.active_forward_owner = None;
            fx.cancel_forward = true;
        }
        fx
    }

    fn prepare_preview_baselines_for_chat(&mut self, key: &ChatKey) {
        if let Some(tabs) = self.tabs.get_mut(key) {
            for tab in &mut tabs.tabs {
                // Preview-mode webviews are torn down on chat switch / disconnect, so their next
                // render will perform a fresh read and needs a fresh pre-read baseline. Source-mode
                // tabs keep cached `source_data`, so they keep their loaded stamp.
                if tab.uses_webview() && let Some(w) = &mut tab.watch {
                    w.prepare_baseline();
                }
            }
        }
    }

    pub fn sync(
        &mut self,
        ctx: Option<PreviewContext>,
        pane_visible: bool,
        window_active: bool,
    ) -> PreviewEffects {
        let mut fx = PreviewEffects { sync_url: true, prepare_and_watch: true, changed: true, ..Default::default() };
        let prev_key = self.current_chat_key();
        let next_key = ctx.as_ref().map(PreviewContext::key);
        let session_changed = prev_key != next_key;
        let was_connected = self.ctx.as_ref().is_some_and(PreviewContext::is_live);
        let now_connected = ctx.as_ref().is_some_and(PreviewContext::is_live);
        let disconnected = was_connected && !now_connected;
        let reconnected = !was_connected && now_connected;
        let resumed = (!self.pane_visible || !self.window_active) && pane_visible && window_active;
        let roots_changed = !session_changed
            && self.ctx.as_ref().zip(ctx.as_ref()).is_some_and(|(a, b)| {
                a.project_folders != b.project_folders || a.profile_homes != b.profile_homes
            });

        self.ctx = ctx;
        self.pane_visible = pane_visible;
        self.window_active = window_active;

        if session_changed || disconnected {
            self.notice.clear();
            self.cancel_pending(&mut fx);
            if let Some(old_key) = prev_key {
                self.prepare_preview_baselines_for_chat(&old_key);
            }
            if disconnected && let Some(cur_key) = &next_key {
                self.prepare_preview_baselines_for_chat(cur_key);
                self.reset_forwards_for_gateway(&cur_key.0);
                fx.drop_forwards_gateway = Some(cur_key.0.clone());
            }
            fx.teardown_all = true;
        } else if !pane_visible || !window_active {
            self.active_stat_owner = None;
            fx.cancel_stat = true;
            if !pane_visible {
                self.active_forward_owner = None;
                fx.cancel_forward = true;
            }
        }

        if (session_changed || roots_changed)
            && let Some(cur) = self.ctx.clone()
            && let Some(tabs) = self.tabs.get_mut(&cur.key())
        {
            let changed = tabs.reconcile_roots(&cur.project_folders, &cur.profile_homes);
            if !changed.is_empty() {
                self.cancel_pending(&mut fx);
                if !fx.teardown_all {
                    for id in changed {
                        fx.teardown_tabs.push((cur.key(), id));
                    }
                }
            }
        }

        fx.reconcile_stat = (reconnected || resumed || session_changed) && pane_visible && window_active && now_connected;
        fx
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_for_chat(
        &mut self,
        key: ChatKey,
        raw: &str,
        label: Option<&str>,
        provenance: PreviewProvenance,
        ctx: PreviewContext,
        reveal: bool,
        pane_visible: bool,
        token_fn: impl FnOnce() -> String,
    ) -> (u64, PreviewEffects) {
        let mut fx = PreviewEffects { changed: true, ..Default::default() };
        let prev_key = self.current_chat_key();
        let before_ports = self.forwarded_ports_for_gateway(&key.0);
        let (tab_id, evicted, rebuild) =
            self.tabs.entry(key.clone()).or_default().open(raw, label, provenance, &ctx, token_fn);
        self.collect_released_ports(&key.0, before_ports, &mut fx);
        if let Some(eid) = evicted {
            fx.teardown_tabs.push((key.clone(), eid));
        }
        if rebuild {
            fx.teardown_tabs.push((key.clone(), tab_id));
        }
        if reveal {
            if prev_key.as_ref() != Some(&key) {
                if let Some(old_key) = prev_key {
                    self.prepare_preview_baselines_for_chat(&old_key);
                }
                fx.teardown_all = true;
            }
            self.cancel_pending(&mut fx);
            self.ctx = Some(ctx);
            self.pane_visible = pane_visible;
            self.notice.clear();
            fx.reset_url_cache = true;
            fx.sync_url = true;
            fx.prepare_and_watch = true;
            fx.reconcile_stat = self.selected_needs_reconcile();
        }
        (tab_id, fx)
    }

    pub fn submit_url(&mut self, raw: &str, token_fn: impl FnOnce() -> String) -> (Option<String>, PreviewEffects) {
        let Some(ctx) = self.ctx.clone() else {
            self.notice = "Open a chat before using Preview.".into();
            return (None, PreviewEffects { changed: true, ..Default::default() });
        };
        let key = ctx.key();
        let before_ports = self.forwarded_ports_for_gateway(&key.0);
        let (tab_id, evicted) = self.tabs.entry(key.clone()).or_default().navigate_selected(raw, &ctx, token_fn);
        let mut fx = PreviewEffects { prepare_and_watch: true, changed: true, ..Default::default() };
        self.collect_released_ports(&key.0, before_ports, &mut fx);
        self.cancel_pending(&mut fx);
        self.notice.clear();
        fx.teardown_tabs.push((key.clone(), tab_id));
        if let Some(eid) = evicted {
            fx.teardown_tabs.push((key, eid));
        }
        let desired = self.current_selected_tab().map(|t| t.display_address().to_owned()).unwrap_or_else(|| raw.to_owned());
        (Some(desired), fx)
    }

    pub fn select_tab(&mut self, tab_id: u64) -> PreviewEffects {
        let Some(key) = self.current_chat_key() else { return PreviewEffects::default() };
        if !self.tabs.get_mut(&key).is_some_and(|t| t.select(tab_id)) {
            return PreviewEffects::default();
        }
        let mut fx = PreviewEffects {
            reset_url_cache: true,
            sync_url: true,
            prepare_and_watch: true,
            reconcile_stat: self.selected_needs_reconcile(),
            changed: true,
            ..Default::default()
        };
        self.cancel_pending(&mut fx);
        self.notice.clear();
        fx
    }

    /// The tab a composer chip for `raw` closes when clicked (Hermes Desktop's `togglePreview`):
    /// `key`'s selected tab, in a visible pane, showing what `raw` opens. `None`: the click opens it.
    pub fn tab_showing(&self, key: &ChatKey, raw: &str, provenance: PreviewProvenance) -> Option<u64> {
        let ctx = self.ctx.as_ref().filter(|ctx| self.pane_visible && ctx.key() == *key)?;
        let tab = self.tabs.get(key)?.selected()?;
        let (_, dedupe_key) = build_kind(raw.trim(), provenance, ctx, String::new);
        (tab.dedupe_key == dedupe_key).then_some(tab.id)
    }

    pub fn close_tab(&mut self, tab_id: u64) -> PreviewEffects {
        let Some(key) = self.current_chat_key() else { return PreviewEffects::default() };
        let before_ports = self.forwarded_ports_for_gateway(&key.0);
        if !self.tabs.get_mut(&key).is_some_and(|t| t.close(tab_id)) {
            return PreviewEffects::default();
        }
        let mut fx = PreviewEffects {
            teardown_tabs: vec![(key.clone(), tab_id)],
            reset_url_cache: true,
            sync_url: true,
            prepare_and_watch: true,
            reconcile_stat: self.selected_needs_reconcile(),
            changed: true,
            ..Default::default()
        };
        self.collect_released_ports(&key.0, before_ports, &mut fx);
        self.cancel_pending(&mut fx);
        self.notice.clear();
        fx
    }

    pub fn close_matching(&mut self, key: &ChatKey, matching_url: &str) -> PreviewEffects {
        let before_ports = self.forwarded_ports_for_gateway(&key.0);
        let closed = self.tabs.get_mut(key).map(|t| t.close_matching(matching_url)).unwrap_or_default();
        let mut fx = PreviewEffects {
            teardown_tabs: closed.iter().map(|&id| (key.clone(), id)).collect(),
            changed: true,
            ..Default::default()
        };
        self.collect_released_ports(&key.0, before_ports, &mut fx);
        if self.current_chat_key().as_ref() == Some(key) && !closed.is_empty() {
            self.cancel_pending(&mut fx);
            fx.reset_url_cache = true;
            fx.sync_url = true;
            fx.prepare_and_watch = true;
            fx.reconcile_stat = self.selected_needs_reconcile();
        }
        fx
    }

    pub fn drop_gateway(&mut self, gateway: &str) -> PreviewEffects {
        self.tabs.retain(|k, _| k.0 != gateway);
        self.stat_unsupported_gateways.remove(gateway);
        let mut fx = PreviewEffects {
            drop_webviews_gateway: Some(gateway.to_owned()),
            drop_forwards_gateway: Some(gateway.to_owned()),
            changed: true,
            ..Default::default()
        };
        if self.active_stat_owner.as_ref().is_some_and(|o| o.gateway == gateway) {
            self.active_stat_owner = None;
            fx.cancel_stat = true;
        }
        if self.active_source_owner.as_ref().is_some_and(|o| o.gateway == gateway) {
            self.active_source_owner = None;
            fx.cancel_source = true;
        }
        if self.active_forward_owner.as_ref().is_some_and(|o| o.gateway == gateway) {
            self.active_forward_owner = None;
            fx.cancel_forward = true;
        }
        if self.ctx.as_ref().is_some_and(|c| c.gateway.id == gateway) {
            fx.cancel_stat = true;
            fx.stop_poll = true;
        }
        fx
    }

    pub fn drop_chat(&mut self, key: &ChatKey) -> PreviewEffects {
        let before_ports = self.forwarded_ports_for_gateway(&key.0);
        self.tabs.remove(key);
        let mut fx = PreviewEffects {
            drop_webviews_chat: Some(key.clone()),
            changed: true,
            ..Default::default()
        };
        self.collect_released_ports(&key.0, before_ports, &mut fx);
        if self.active_stat_owner.as_ref().is_some_and(|o| o.chat_key() == *key) {
            self.active_stat_owner = None;
            fx.cancel_stat = true;
        }
        if self.active_source_owner.as_ref().is_some_and(|o| o.chat_key() == *key) {
            self.active_source_owner = None;
            fx.cancel_source = true;
        }
        if self.active_forward_owner.as_ref().is_some_and(|o| o.chat_key() == *key) {
            self.active_forward_owner = None;
            fx.cancel_forward = true;
        }
        if self.current_chat_key().as_ref() == Some(key) {
            fx.cancel_stat = true;
            fx.stop_poll = true;
        }
        fx
    }

    pub fn toggle_mode(&mut self, mode: PreviewMode) -> PreviewEffects {
        let Some(key) = self.current_chat_key() else { return PreviewEffects::default() };
        let Some(tab_id) = self.current_selected_tab().map(|t| t.id) else { return PreviewEffects::default() };
        if !self.tabs.get_mut(&key).is_some_and(|t| t.set_mode(tab_id, mode)) {
            return PreviewEffects::default();
        }
        PreviewEffects { prepare_and_watch: mode == PreviewMode::Source, changed: true, ..Default::default() }
    }

    pub fn reload_selected(&mut self) -> PreviewEffects {
        let Some(ctx) = self.ctx.clone() else { return PreviewEffects::default() };
        let key = ctx.key();
        let unsupported = self.stat_unsupported_gateways.contains(&ctx.gateway.id);
        let mut fx = PreviewEffects { changed: true, ..Default::default() };
        self.cancel_pending(&mut fx);
        self.notice.clear();
        let Some(tab) = self.tabs.get_mut(&key).and_then(PreviewTabs::selected_mut) else {
            return PreviewEffects::default();
        };
        let had_error = tab.error.is_some();
        if tab.crashed {
            fx.teardown_tabs.push((key.clone(), tab.id));
        }
        tab.reset_for_reload();
        if let Some(port) = tab.needs_forward() {
            if had_error {
                fx.release_forwards.push((ctx.gateway.id.clone(), port));
            }
            fx.teardown_tabs.push((key, tab.id));
            fx.prepare_and_watch = ctx.is_live();
            return fx;
        }
        if let Some(w) = &mut tab.watch {
            if ctx.is_live() && !unsupported {
                w.prepare_baseline();
                fx.prepare_and_watch = true;
                return fx;
            }
            w.needs_baseline = false;
        }
        fx.load = ctx.is_live().then(|| tab.load_ready(&ctx));
        fx.sync_poll = true;
        fx
    }

    /// Clears `needs_baseline` when `/api/fs/stat` is known unsupported on the current gateway.
    pub fn settle_unsupported_baseline(&mut self) {
        if let Some(ctx) = &self.ctx
            && self.stat_unsupported_gateways.contains(&ctx.gateway.id)
            && let Some(w) = self
                .tabs
                .get_mut(&ctx.key())
                .and_then(PreviewTabs::selected_mut)
                .and_then(|t| t.watch.as_mut())
        {
            w.needs_baseline = false;
        }
    }

    /// Single entry point for dispatching EITHER a pre-read baseline stat OR a watch poll.
    /// Guarantees at most one stat request is in flight and captures the full `PreviewOwner`.
    pub fn begin_stat(&mut self, poll_if_ready: bool) -> Option<FileRequest> {
        let ctx = self.ctx.clone()?;
        if !self.pane_visible
            || !ctx.is_live()
            || self.stat_unsupported_gateways.contains(&ctx.gateway.id)
            || self.active_stat_owner.is_some()
        {
            return None;
        }
        let tab = self.tabs.get(&ctx.key())?.selected()?;
        if !tab.needs_baseline() && (!poll_if_ready || !self.window_active) {
            return None;
        }
        let (root, path) = tab.file_watch_target()?;
        let owner = ctx.owner(tab.id, tab.generation);
        self.active_stat_owner = Some(owner.clone());
        Some(FileRequest { owner, root: root.to_owned(), path: path.to_owned() })
    }

    pub fn on_stat_ok(&mut self, owner: &PreviewOwner, stamp: String) -> PreviewEffects {
        if self.active_stat_owner.as_ref() != Some(owner) {
            return PreviewEffects::default();
        }
        self.active_stat_owner = None;
        let Some(ctx) = self.ctx.clone() else { return PreviewEffects::default() };
        if !ctx.is_live() || !self.pane_visible || !owner.same_chat(&ctx) {
            return PreviewEffects::default();
        }
        let Some(tab) = self.tabs.get_mut(&owner.chat_key()).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return PreviewEffects::default();
        };
        if tab.generation != owner.generation {
            return PreviewEffects::default();
        }
        let Some(outcome) = tab.watch.as_mut().map(|w| w.on_ok(stamp)) else {
            return PreviewEffects::default();
        };
        match outcome {
            PreviewStatDecision::Unchanged => PreviewEffects::default(),
            PreviewStatDecision::BaselineSet => PreviewEffects {
                load: Some(tab.load_ready(&ctx)),
                sync_poll: true,
                changed: true,
                ..Default::default()
            },
            PreviewStatDecision::Changed => {
                tab.reset_for_reload();
                let load = tab.load_ready(&ctx);
                self.active_source_owner = None;
                PreviewEffects {
                    cancel_source: true,
                    load: Some(load),
                    sync_poll: true,
                    changed: true,
                    ..Default::default()
                }
            }
        }
    }

    pub fn on_stat_err(&mut self, owner: &PreviewOwner, unsupported_route: bool) -> PreviewEffects {
        if self.active_stat_owner.as_ref() != Some(owner) {
            return PreviewEffects::default();
        }
        self.active_stat_owner = None;
        let Some(ctx) = self.ctx.clone() else { return PreviewEffects::default() };
        if !owner.same_chat(&ctx) {
            return PreviewEffects::default();
        }
        let Some(tab) = self.tabs.get_mut(&owner.chat_key()).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return PreviewEffects::default();
        };
        if tab.generation != owner.generation {
            return PreviewEffects::default();
        }
        let Some(settled_baseline) = tab.watch.as_mut().map(|w| w.on_err(unsupported_route)) else {
            return PreviewEffects::default();
        };
        if unsupported_route {
            self.stat_unsupported_gateways.insert(owner.gateway.clone());
        }
        PreviewEffects {
            stop_poll: unsupported_route,
            load: settled_baseline.then(|| tab.load_ready(&ctx)),
            changed: true,
            ..Default::default()
        }
    }

    /// Validates that the active selected tab needs a P2P forward lease and captures its
    /// `PreviewOwner` so late completions are fenced across tab close, chat switch, reload, or pause.
    pub fn begin_forward(&mut self) -> Option<ForwardRequest> {
        let ctx = self.ctx.clone()?;
        if !self.pane_visible || !ctx.is_live() || self.active_forward_owner.is_some() {
            return None;
        }
        let tab = self.tabs.get_mut(&ctx.key())?.selected_mut()?;
        if tab.crashed {
            return None;
        }
        let remote_port = tab.needs_forward()?;
        tab.loading = true;
        tab.error = None;
        let owner = ctx.owner(tab.id, tab.generation);
        self.active_forward_owner = Some(owner.clone());
        Some(ForwardRequest { owner, remote_port })
    }

    /// Applies a completed `forward_preview` lease if `owner` is still active; returns `true` when
    /// accepted so the caller knows whether to retain or immediately release the lease.
    pub fn on_forward_ok(&mut self, owner: &PreviewOwner, local_port: u16) -> (bool, PreviewEffects) {
        if self.active_forward_owner.as_ref() != Some(owner) {
            return (false, PreviewEffects::default());
        }
        self.active_forward_owner = None;
        let Some(ctx) = self.ctx.clone() else {
            return (false, PreviewEffects::default());
        };
        if !ctx.is_live() || !owner.same_chat(&ctx) {
            return (false, PreviewEffects::default());
        }
        let Some(tab) = self.tabs.get_mut(&owner.chat_key()).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return (false, PreviewEffects::default());
        };
        if tab.generation != owner.generation {
            return (false, PreviewEffects::default());
        }
        let PreviewTabKind::Web { url, forward: Some(state), .. } = &mut tab.kind else {
            return (false, PreviewEffects::default());
        };
        let Some(load_url) = preview_forwarded_url(url.clone(), local_port) else {
            *state = ForwardState::Failed;
            tab.loading = false;
            tab.error = Some("The forwarded preview address could not be built.".into());
            return (false, PreviewEffects { changed: true, ..Default::default() });
        };
        *state = ForwardState::Ready {
            local_port,
            load_url,
            origin: format!("http://127.0.0.1:{local_port}"),
        };
        tab.loading = false;
        tab.error = None;
        (true, PreviewEffects { changed: true, ..Default::default() })
    }

    pub fn on_forward_err(&mut self, owner: &PreviewOwner, message: String) -> PreviewEffects {
        if self.active_forward_owner.as_ref() != Some(owner) {
            return PreviewEffects::default();
        }
        self.active_forward_owner = None;
        let Some(ctx) = self.ctx.clone() else {
            return PreviewEffects::default();
        };
        if !owner.same_chat(&ctx) {
            return PreviewEffects::default();
        }
        let Some(tab) = self.tabs.get_mut(&owner.chat_key()).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return PreviewEffects::default();
        };
        if tab.generation != owner.generation {
            return PreviewEffects::default();
        }
        if let PreviewTabKind::Web { forward: Some(state), .. } = &mut tab.kind {
            *state = ForwardState::Failed;
        }
        tab.loading = false;
        tab.error = Some(message);
        PreviewEffects { changed: true, ..Default::default() }
    }

    /// Validates that `owner` still owns the active chat & selected source tab before dispatching
    /// `Work::Read`. Never combines chat A's path with chat B's context.
    pub fn begin_source_read(&mut self, owner: &PreviewOwner) -> Option<FileRequest> {
        let ctx = self.ctx.as_ref()?;
        if !ctx.is_live() || !owner.same_chat(ctx) || self.active_source_owner.is_some() {
            return None;
        }
        let tab = self.tabs.get(&owner.chat_key())?.selected()?;
        if tab.id != owner.tab_id
            || tab.generation != owner.generation
            || !(tab.shows_source() || tab.is_markdown())
            || tab.needs_baseline()
            || tab.source_data.is_some()
            || tab.source_error.is_some()
        {
            return None;
        }
        let (root, path) = tab.file_watch_target()?;
        self.active_source_owner = Some(owner.clone());
        Some(FileRequest { owner: owner.clone(), root: root.to_owned(), path: path.to_owned() })
    }

    pub fn on_source_result(&mut self, owner: &PreviewOwner, result: Result<PreviewSource, String>) -> bool {
        if self.active_source_owner.as_ref() != Some(owner) {
            return false;
        }
        self.active_source_owner = None;
        if !self.ctx.as_ref().is_some_and(|ctx| owner.same_chat(ctx)) {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(&owner.chat_key()).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return false;
        };
        if tab.generation != owner.generation {
            return false;
        }
        match result {
            Ok(source) => {
                if source.truncated && let PreviewTabKind::File { kind: FilePreviewKind::Markdown, mode, .. } = &mut tab.kind {
                    *mode = PreviewMode::Source;
                }
                tab.source_data = Some(source);
            }
            Err(error) => tab.source_error = Some(error),
        }
        true
    }

    /// Routes a WebView delegate event strictly to the OWNING chat/tab/view instance, dropping
    /// events from closed, evicted, switched, disconnected, or rebuilt views.
    pub fn on_webview_event(
        &mut self,
        owner: &PreviewOwner,
        view_matches: bool,
        kind: WebViewEventKind,
    ) -> PreviewEffects {
        let mut fx = PreviewEffects::default();
        if !view_matches {
            return fx;
        }
        let key = owner.chat_key();
        let is_active_selected = self.current_chat_key().as_ref() == Some(&key)
            && self.tabs.get(&key).and_then(PreviewTabs::selected_id) == Some(owner.tab_id);

        if let WebViewEventKind::OpenExternal { url } = kind {
            if is_active_selected {
                fx.open_external = Some(url);
            }
            return fx;
        }

        let Some(tab) = self.tabs.get_mut(&key).and_then(|t| t.by_id_mut(owner.tab_id)) else {
            return fx;
        };
        if matches!(kind, WebViewEventKind::ProcessTerminated) {
            tab.loading = false;
            tab.crashed = true;
            fx.teardown_tabs.push((key, owner.tab_id));
            fx.changed = true;
            return fx;
        }
        if tab.generation != owner.generation {
            return fx;
        }

        match kind {
            WebViewEventKind::Started => {
                tab.loading = true;
                tab.error = None;
                fx.changed = true;
            }
            WebViewEventKind::Finished { url, title, can_go_back, can_go_forward } => {
                tab.loading = false;
                tab.web_can_go_back = can_go_back;
                tab.web_can_go_forward = can_go_forward;
                let mut file_navigated = false;
                match &mut tab.kind {
                    PreviewTabKind::Web { origin, current_url, forward, .. } => {
                        if let Some(u) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                            if let Some(ForwardState::Ready { origin: local_origin, load_url, .. }) = forward {
                                // Keep the logical gateway-host URL in the address bar rather than
                                // exposing the ephemeral `127.0.0.1:<local_port>` listener.
                                if let Some(rest) = u.strip_prefix(local_origin.as_str())
                                    && (rest.is_empty()
                                        || rest.starts_with('/')
                                        || rest.starts_with('?')
                                        || rest.starts_with('#'))
                                {
                                    *current_url = format!("{origin}{rest}");
                                    *load_url = u;
                                }
                            } else {
                                *current_url = u;
                            }
                        }
                        if let Some(title) = title {
                            tab.label = title;
                        }
                    }
                    PreviewTabKind::File { path, root, token, kind: file_kind, mode } => {
                        if let Some(url_str) = url
                            && let Some(new_path) = root.resolve_scheme_url(token, &url_str)
                            && new_path != *path
                        {
                            *path = new_path;
                            if let PreviewRoot::Project { relative_path, .. } = root
                                && let Some(rel) = preview_scheme_relative_path(token, &url_str)
                            {
                                *relative_path = rel;
                            }
                            *file_kind = classify_file_preview(path);
                            if *file_kind == FilePreviewKind::BinaryRenderable {
                                *mode = PreviewMode::Preview;
                            }
                            tab.label = filename_label(path);
                            tab.dedupe_key = format!("file:{path}");
                            tab.source_data = None;
                            tab.source_error = None;
                            if let Some(watch) = &mut tab.watch {
                                if *file_kind == FilePreviewKind::Markdown {
                                    watch.prepare_baseline();
                                } else {
                                    watch.follow_navigated();
                                }
                            }
                            file_navigated = true;
                        }
                    }
                    PreviewTabKind::Message { .. } => {}
                }
                if file_navigated {
                    let native = tab.is_markdown();
                    if native {
                        tab.generation = tab.generation.wrapping_add(1);
                        fx.teardown_tabs.push((key, owner.tab_id));
                    }
                    if is_active_selected {
                        self.cancel_pending(&mut fx);
                        fx.prepare_and_watch = native;
                        fx.reconcile_stat = !native;
                    }
                }
                fx.sync_url = is_active_selected;
                fx.changed = true;
            }
            WebViewEventKind::Failed { message } => {
                tab.loading = false;
                tab.error = Some(message);
                fx.changed = true;
            }
            WebViewEventKind::SchemeError { is_entry, message } => {
                if is_entry {
                    tab.loading = false;
                    tab.error = Some(message);
                    fx.changed = true;
                } else if is_active_selected {
                    self.notice = message;
                    fx.changed = true;
                }
            }
            WebViewEventKind::DownloadBlocked if is_active_selected => {
                self.notice = "Downloads inside Preview are blocked. Use Save… from the chat instead.".into();
                fx.changed = true;
            }
            _ => {}
        }
        fx
    }
}

// MARK: - Composer generated-files row & Markdown preview links (D7)

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewArtifactChip {
    /// Canonical dedupe key (resolved gateway path or normalized loopback URL).
    pub id: String,
    /// Raw target value to open on click.
    pub target: String,
    /// Short display label.
    pub label: String,
    /// File provenance vs web URL provenance.
    pub provenance: PreviewProvenance,
}

/// Extracts only small path/URL argument fields from a live `ToolStart` JSON payload so huge
/// `write_file` HTML/SVG bodies (>64 KB) are dropped without losing the generated file path.
pub fn extract_tool_path_args(arguments: &str) -> Option<String> {
    let trimmed = arguments.trim();
    if trimmed.is_empty() {
        return None;
    }
    fn keep_small(v: &serde_json::Value) -> Option<serde_json::Value> {
        match v {
            serde_json::Value::String(s) if s.len() <= MAX_TOOL_ARG_FIELD_BYTES => Some(v.clone()),
            serde_json::Value::Array(items) => {
                let kept: Vec<_> = items.iter().filter_map(keep_small).collect();
                (!kept.is_empty()).then_some(serde_json::Value::Array(kept))
            }
            serde_json::Value::Object(map) => {
                let out: serde_json::Map<_, _> =
                    map.iter().filter_map(|(k, v)| Some((k.clone(), keep_small(v)?))).collect();
                (!out.is_empty()).then_some(serde_json::Value::Object(out))
            }
            _ => None,
        }
    }
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return keep_small(&parsed).map(|v| v.to_string());
    }
    (trimmed.len() <= MAX_TOOL_ARG_FIELD_BYTES).then(|| trimmed.to_owned())
}

/// Extracts up to `MAX_COMPOSER_ARTIFACTS` previewable artifacts (`.html`, `.htm`, `.svg`, `.pdf`,
/// or loopback URLs) from tool rows using core's file-provenance artifact scanner. Never includes
/// local attachments or `file:` URIs.
pub fn preview_artifacts_from_tool_rows(
    tool_rows_json: &serde_json::Value,
    cwd: Option<&str>,
) -> Vec<PreviewArtifactChip> {
    let scan = artifacts_in_messages_with_file_provenance(&tool_rows_json.to_string());
    let mut chips: Vec<PreviewArtifactChip> = Vec::new();
    for artifact in scan.artifacts {
        let lower = artifact.value.to_ascii_lowercase();
        if lower.starts_with("file:") || lower.starts_with("data:") {
            continue;
        }
        let (provenance, id) = match artifact.kind {
            ArtifactKind::Link if is_loopback_http_url(&artifact.value) => {
                let id = link_identity(&artifact.value).unwrap_or_else(|| artifact.value.trim_end_matches('/').to_owned());
                (PreviewProvenance::Address, id)
            }
            ArtifactKind::File | ArtifactKind::Image
                if matches!(file_extension(&artifact.value).as_deref(), Some("html" | "htm" | "svg" | "pdf"))
                    && !artifact.value.replace('\\', "/").split('/').any(|s| s == "..") =>
            {
                let canonical = match resolve_preview_file_target(artifact.value.clone(), cwd.map(str::to_owned)) {
                    PreviewTarget::File { path } => path,
                    _ => artifact.value.clone(),
                };
                (PreviewProvenance::File, canonical)
            }
            _ => continue,
        };
        if chips.iter().any(|c| c.id == id) {
            continue;
        }
        let label = if provenance == PreviewProvenance::File {
            artifact.label
        } else {
            strip_http_scheme(&artifact.value)
        };
        chips.push(PreviewArtifactChip { id, target: artifact.value, label, provenance });
        if chips.len() >= MAX_COMPOSER_ARTIFACTS {
            break;
        }
    }
    chips
}

/// Builds a JSON array of tool rows from loaded `TranscriptMessage`s and extracts composer chips.
pub fn preview_artifacts_from_messages(messages: &[TranscriptMessage], cwd: Option<&str>) -> Vec<PreviewArtifactChip> {
    let rows: Vec<serde_json::Value> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == "tool")
        .map(|(idx, m)| {
            serde_json::json!({
                "role": "tool",
                "tool_name": m.tool_name,
                "tool_args": m.tool_args,
                "content": m.text,
                "timestamp": m.timestamp.unwrap_or((idx + 1) as f64),
            })
        })
        .collect();
    if rows.is_empty() {
        Vec::new()
    } else {
        preview_artifacts_from_tool_rows(&serde_json::Value::Array(rows), cwd)
    }
}

/// Extracts chips from one completed live tool call and merges them into `existing` (newest first,
/// capped at `MAX_COMPOSER_ARTIFACTS`).
pub fn merge_tool_preview_artifacts(
    existing: &mut Vec<PreviewArtifactChip>,
    tool_name: &str,
    tool_args: Option<&str>,
    output: &str,
    cwd: Option<&str>,
) {
    let rows = serde_json::json!([{
        "role": "tool", "tool_name": tool_name, "tool_args": tool_args, "content": output, "timestamp": 1.0,
    }]);
    for chip in preview_artifacts_from_tool_rows(&rows, cwd).into_iter().rev() {
        existing.retain(|c| c.id != chip.id);
        existing.insert(0, chip);
    }
    existing.truncate(MAX_COMPOSER_ARTIFACTS);
}

/// The chat a composer chip belongs to: gateway, profile and session.
pub type ChipChat = (String, String, String);

/// Composer chips the owner dismissed, per chat, kept while the app runs (Hermes Desktop's
/// `preview-status.ts` dismissed ids). The same artifact named again stays hidden; one with a
/// new id shows.
#[derive(Clone, Debug, Default)]
pub struct DismissedChips {
    by_chat: HashMap<ChipChat, HashSet<String>>,
}

impl DismissedChips {
    pub fn dismiss(&mut self, chat: &ChipChat, id: &str) {
        self.by_chat.entry(chat.clone()).or_default().insert(id.to_owned());
    }

    pub fn dismiss_all(&mut self, chat: &ChipChat, ids: impl IntoIterator<Item = String>) {
        self.by_chat.entry(chat.clone()).or_default().extend(ids);
    }

    pub fn is_dismissed(&self, chat: &ChipChat, id: &str) -> bool {
        self.by_chat.get(chat).is_some_and(|ids| ids.contains(id))
    }
}

/// One chip as the composer row shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownChip {
    pub chip: PreviewArtifactChip,
    /// Set when the chat's P2P gateway does not forward the link's port by default: the chip
    /// shows muted, with this as its tooltip.
    pub not_forwarded_hint: Option<String>,
}

/// The tooltip of a chip on a port a P2P gateway does not forward by default.
pub fn p2p_not_forwarded_hint(port: u16) -> String {
    format!(
        "Port {port} isn't in this P2P gateway's default forwarded ports ({}). It may still work if the gateway allows it.",
        p2p_default_forward_ports_label()
    )
}

/// The composer row of `chat`: without the chips the owner dismissed and the links to a
/// gateway's own API/dashboard (web preview tabs refuse those), and with links a P2P gateway
/// does not forward by default flagged. `gateway` is the chat's; `None` (removed since) only
/// drops the reserved links.
pub fn shown_preview_chips(
    chips: &[PreviewArtifactChip],
    chat: &ChipChat,
    dismissed: &DismissedChips,
    gateway: Option<&GatewayConfig>,
    all_gateways: &[GatewayConfig],
    discovered_ports: &[u16],
) -> Vec<ShownChip> {
    chips
        .iter()
        .filter(|chip| !dismissed.is_dismissed(chat, &chip.id))
        .filter_map(|chip| {
            let access = match (chip.provenance, gateway) {
                (PreviewProvenance::File, _) => PreviewLinkAccess::Openable,
                (PreviewProvenance::Address, Some(gateway)) => preview_link_access(
                    chip.target.clone(),
                    gateway.clone(),
                    all_gateways.to_vec(),
                    discovered_ports.to_vec(),
                ),
                (PreviewProvenance::Address, None) => {
                    if is_reserved_gateway_web_url(chip.target.clone(), all_gateways.to_vec(), discovered_ports.to_vec()) {
                        PreviewLinkAccess::GatewayReserved
                    } else {
                        PreviewLinkAccess::Openable
                    }
                }
            };
            let not_forwarded_hint = match access {
                PreviewLinkAccess::GatewayReserved => return None,
                PreviewLinkAccess::P2pNotForwardedByDefault { port } => Some(p2p_not_forwarded_hint(port)),
                PreviewLinkAccess::Openable | PreviewLinkAccess::NotLoopbackWeb => None,
            };
            Some(ShownChip { chip: chip.clone(), not_forwarded_hint })
        })
        .collect()
}

/// Icon name in `assets/icons` for a preview chip: code (html/js/css/ts), document (md/txt/pdf),
/// image (png/jpg/gif/svg/webp), and `globe` only for URLs.
pub fn preview_chip_icon(provenance: PreviewProvenance, target: &str) -> &'static str {
    if provenance == PreviewProvenance::Address {
        return "globe";
    }
    match file_extension(target).as_deref() {
        Some("html" | "htm" | "js" | "mjs" | "cjs" | "jsx" | "css" | "scss" | "ts" | "tsx") => "code",
        Some("md" | "markdown" | "txt" | "pdf") => "file-text",
        Some("png" | "jpg" | "jpeg" | "gif" | "svg" | "webp") => "image",
        _ => "file",
    }
}

/// Parent directory of a file chip target (without trailing slash), or `None` for URLs or bare names.
pub fn chip_folder_path(provenance: PreviewProvenance, target: &str) -> Option<String> {
    if provenance == PreviewProvenance::Address {
        return None;
    }
    let normalized = target.replace('\\', "/");
    let (dir, _) = normalized.rsplit_once('/')?;
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Last folder segment of a file chip target (e.g. `"surfaces"` for `"/a/surfaces/chat.html"`).
pub fn chip_last_folder(provenance: PreviewProvenance, target: &str) -> Option<String> {
    let dir = chip_folder_path(provenance, target)?;
    dir.rsplit('/').find(|seg| !seg.is_empty()).map(str::to_owned)
}

/// How many chips fit inline in the quiet preview strip at `available_width_px` (at most 4,
/// fewer when narrow so names can still ellipsize cleanly up to 200 px).
pub fn strip_chip_limit(available_width_px: f32) -> usize {
    if available_width_px < 420.0 {
        1
    } else if available_width_px < 580.0 {
        2
    } else if available_width_px < 720.0 {
        3
    } else {
        MAX_STRIP_CHIPS
    }
}

/// Display metadata for one chip in the quiet preview strip or its overflow popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripChipDisplay {
    pub shown: ShownChip,
    pub icon: &'static str,
    /// Last folder segment shown in FAINT before the name ONLY when two shown strip chips share a name.
    pub disambiguator: Option<String>,
    /// Parent folder path for the overflow list subtitle.
    pub folder: Option<String>,
}

/// Pure layout decision for the quiet preview strip: inline visible chips (newest first, capped),
/// all chips for the "+N more" popover (newest first), and the overflow count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewStripLayout {
    pub visible: Vec<StripChipDisplay>,
    pub all: Vec<StripChipDisplay>,
    pub overflow_count: usize,
}

pub fn preview_strip_layout(shown: Vec<ShownChip>, max_visible: usize) -> PreviewStripLayout {
    let limit = max_visible.min(MAX_STRIP_CHIPS);
    let visible_count = shown.len().min(limit);
    let mut visible_name_counts: HashMap<&str, usize> = HashMap::new();
    for item in shown.iter().take(visible_count) {
        *visible_name_counts.entry(item.chip.label.as_str()).or_insert(0) += 1;
    }
    let all: Vec<StripChipDisplay> = shown
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let icon = preview_chip_icon(item.chip.provenance, &item.chip.target);
            let folder = chip_folder_path(item.chip.provenance, &item.chip.target);
            let disambiguator = if index < visible_count
                && visible_name_counts.get(item.chip.label.as_str()).copied().unwrap_or(0) > 1
            {
                chip_last_folder(item.chip.provenance, &item.chip.target)
            } else {
                None
            };
            StripChipDisplay { shown: item.clone(), icon, disambiguator, folder }
        })
        .collect();
    let visible = all.iter().take(visible_count).cloned().collect();
    let overflow_count = all.len().saturating_sub(visible_count);
    PreviewStripLayout { visible, all, overflow_count }
}

/// Classification of a Markdown link destination for Preview entry points (D7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownLinkKind {
    /// Safe `http://` or `https://` web link (plain click → `links::open`, menu → "Open in Preview").
    Web(String),
    /// `#media:<path>`, `#preview:<target>`, or a safe gateway file path (click → Preview pane).
    Preview { target: String, provenance: PreviewProvenance },
}

fn is_gateway_file_ref(path: &str) -> bool {
    matches!(
        hermes_core::classify_message_file_path(path.to_owned()),
        hermes_core::MessageFileReference::GatewayAbsolute
            | hermes_core::MessageFileReference::GatewayRelative
    )
}

/// Classifies a Markdown link href: accepts safe `http(s)` URLs, `#media:<path>`, `#preview:<target>`,
/// and safe gateway file paths (no `..`, no `file:` / `javascript:` / `data:` schemes).
pub fn classify_markdown_link(raw: &str) -> Option<MarkdownLinkKind> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 || raw.chars().any(|c| c.is_control() || c == '\\') {
        return None;
    }
    if crate::address::is_safe_markdown_web_url(raw) {
        return Some(MarkdownLinkKind::Web(raw.to_owned()));
    }
    if let Some(encoded) = raw.strip_prefix("#media:") {
        let decoded = percent_decode_strict(encoded)?;
        return is_gateway_file_ref(&decoded).then_some(MarkdownLinkKind::Preview {
            target: decoded,
            provenance: PreviewProvenance::File,
        });
    }
    if let Some(encoded) = raw.strip_prefix("#preview:") {
        let decoded = percent_decode_strict(encoded)?;
        let trimmed = decoded.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty()
            || ["file:", "javascript:", "data:", "about:"].iter().any(|p| lower.starts_with(p))
        {
            return None;
        }
        return Some(MarkdownLinkKind::Preview {
            target: trimmed.to_owned(),
            provenance: PreviewProvenance::Address,
        });
    }
    let lower = raw.to_ascii_lowercase();
    if raw.starts_with('#')
        || raw.contains("://")
        || raw.chars().any(char::is_whitespace)
        || ["file:", "javascript:", "data:", "mailto:", "tel:"].iter().any(|p| lower.starts_with(p))
    {
        return None;
    }
    (file_extension(raw).is_some() && is_gateway_file_ref(raw)).then(|| MarkdownLinkKind::Preview {
        target: raw.to_owned(),
        provenance: PreviewProvenance::File,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::preview_scheme_url;

    fn gw(id: &str, mode: &str, endpoint: &str, runs_on_this_mac: bool) -> GatewayConfig {
        GatewayConfig {
            id: id.into(),
            name: id.into(),
            endpoint: endpoint.into(),
            auth_token: None,
            operator_name: "Ana".into(),
            is_active: true,
            mode: mode.into(),
            ssh_host: Some("box".into()),
            ssh_user: None,
            ssh_port: None,
            ssh_key_path: None,
            ssh_key_id: None,
            ssh_remote_port: None,
            credential_kind: "session_token".into(),
            runs_on_this_mac,
            has_auth_token: true,
            token_unreadable_reason: None,
            pinned_ca_pem: None,
            p2p_server_key: None,
            p2p_bootstrap: None,
            p2p_device_key_id: None,
            p2p_device_public_key: None,
            p2p_label: None,
            p2p_pending: false,
            p2p_invite_id: None,
            paused: false,
            auth_username: None,
        }
    }

    fn ctx_for(gateway: GatewayConfig, session: &str, cwd: Option<&str>, projects: Vec<String>) -> PreviewContext {
        PreviewContext {
            all_gateways: vec![gateway.clone()],
            gateway,
            session: session.into(),
            profile: "default".into(),
            cwd: cwd.map(str::to_owned),
            project_folders: projects,
            profile_homes: vec!["/Users/ana/.hermes".into()],
            discovered_ports: Vec::new(),
            connected: true,
        }
    }

    #[test]
    fn root_rule_prefers_project_folder_and_uses_exact_file_outside_or_for_forbidden_roots() {
        let profiles = vec!["/Users/ana/.hermes".into()];
        let projects = vec![
            "/".into(),
            "/Users/ana".into(),
            "/Users/ana/.hermes".into(),
            "/Users/ana/work".into(),
            "/Users/ana/work/demo".into(),
        ];
        let inside = choose_file_root("/Users/ana/work/demo/pages/index-v7.19.html", &projects, &profiles).unwrap();
        assert_eq!(
            inside,
            PreviewRoot::Project { root: "/Users/ana/work/demo".into(), relative_path: "pages/index-v7.19.html".into() }
        );
        let tok = "0123456789abcdef";
        let css = preview_scheme_url(tok, "pages/style.css").unwrap();
        assert_eq!(inside.resolve_scheme_url(tok, &css).as_deref(), Some("/Users/ana/work/demo/pages/style.css"));

        for outside in ["/Users/ana/index-v7.19.html", "/Users/ana/.hermes/plans/demo.html", "/tmp/report.html"] {
            let root = choose_file_root(outside, &projects, &profiles).unwrap();
            assert!(matches!(root, PreviewRoot::ExactFile { .. }), "{outside}");
            let entry = root.entry_scheme_url(tok).unwrap();
            assert_eq!(root.resolve_scheme_url(tok, &entry).as_deref(), Some(outside));
            let sibling = preview_scheme_url(tok, "sibling.css").unwrap();
            assert_eq!(root.resolve_scheme_url(tok, &sibling), None);
        }
    }

    /// Regression (agy B3): projects/profiles only apply when the chat's gateway is active, and
    /// forbidden roots are skipped in the `owns_cwd` fallback.
    #[test]
    fn multi_gateway_and_forbidden_owns_cwd_confinement() {
        let profiles = vec!["/Users/ana/.hermes".into()];
        let stored = vec![
            ProjectInfo {
                id: "bad".into(),
                name: "Bad".into(),
                primary_path: Some("/".into()),
                archived: false,
                folders: vec!["/srv/extra".into()],
            },
            ProjectInfo {
                id: "good".into(),
                name: "Good".into(),
                primary_path: Some("/srv/proj".into()),
                archived: false,
                folders: Vec::new(),
            },
        ];
        assert!(select_project_folders(Some("gw-a"), "gw-b", &[], &stored, "s1", Some("/srv/proj"), &profiles).is_empty());
        assert!(select_project_folders(Some("gw-a"), "gw-a", &[], &stored, "s-other", Some("/opt/other"), &profiles).is_empty());
        assert_eq!(
            select_project_folders(Some("gw-a"), "gw-a", &[], &stored, "s-new", Some("/srv/proj/sub"), &profiles),
            vec!["/srv/proj".to_owned()]
        );
    }

    /// Regression (claude M1, agy B1, codex M4+B1): globally unique tab IDs + full `PreviewOwner`
    /// prevent cross-chat event collision, stale source writes, stale stat callbacks, and stuck
    /// Source loading when switching away mid-read.
    #[test]
    fn ownership_fences_webview_events_source_reads_and_stat_callbacks() {
        let mut state = PreviewState::default();
        let g1 = gw("g1", "remote", "wss://gw1.example/api/ws", false);
        let g2 = gw("g2", "remote", "wss://gw2.example/api/ws", false);
        let ctx_a = ctx_for(g1, "chat-a", Some("/srv/a"), vec!["/srv/a".into()]);
        let ctx_b = ctx_for(g2, "chat-b", Some("/srv/b"), vec!["/srv/b".into()]);

        state.sync(Some(ctx_a.clone()), true, true);
        let (tab_a, _) = state.open_for_chat(
            ctx_a.key(), "/srv/a/notes.txt", None, PreviewProvenance::File, ctx_a.clone(), true, true, || "a".repeat(16),
        );
        let stat_a = state.begin_stat(false).expect("baseline stat for chat A");
        assert_eq!((stat_a.owner.gateway.as_str(), stat_a.owner.session.as_str()), ("g1", "chat-a"));

        // Switch to Chat B while Chat A's baseline stat is in flight!
        let switch_fx = state.sync(Some(ctx_b.clone()), true, true);
        assert!(switch_fx.teardown_all, "chat switch tears down hidden chat webviews");
        assert!(switch_fx.cancel_stat, "chat switch cancels in-flight stat");

        let (tab_b, _) = state.open_for_chat(
            ctx_b.key(), "/srv/b/index.html", None, PreviewProvenance::File, ctx_b.clone(), true, true, || "b".repeat(16),
        );
        assert_ne!(tab_a, tab_b, "tab IDs must be globally unique across chats");

        // Late stat callback for Chat A must be ignored, and must NOT trigger a Source read with Chat B's context!
        assert_eq!(state.on_stat_ok(&stat_a.owner, "stamp-a".into()), PreviewEffects::default());
        assert_eq!(state.begin_source_read(&stat_a.owner), None);

        // Late WebView ProcessTerminated from Chat A's torn-down view (`view_matches == false`) must NOT crash B!
        let late_crash = state.on_webview_event(&stat_a.owner, false, WebViewEventKind::ProcessTerminated);
        assert!(!late_crash.changed && late_crash.teardown_tabs.is_empty());
        assert!(!state.current_selected_tab().unwrap().crashed);

        // Even a live event for Chat A routes ONLY to Chat A!
        let crash_a = state.on_webview_event(&stat_a.owner, true, WebViewEventKind::ProcessTerminated);
        assert_eq!(crash_a.teardown_tabs, vec![(ctx_a.key(), tab_a)]);
        assert!(state.tabs.get(&ctx_a.key()).unwrap().by_id(tab_a).unwrap().crashed);
        assert!(!state.current_selected_tab().unwrap().crashed);

        // OpenExternal from a non-active chat is ignored.
        let bg_ext = state.on_webview_event(
            &stat_a.owner,
            true,
            WebViewEventKind::OpenExternal { url: "https://example.com".into() },
        );
        assert_eq!(bg_ext.open_external, None);

        // Source read fencing: start Source read on Chat B, switch away before reply, then switch back
        // -> late reply is dropped AND returning to Chat B cleanly dispatches a fresh Source read!
        let stat_b = state.begin_stat(false).expect("baseline stat for chat B");
        assert!(state.on_stat_ok(&stat_b.owner, "s1".into()).load.is_some());
        assert!(state.toggle_mode(PreviewMode::Source).changed);
        let src_b = state.begin_source_read(&stat_b.owner).expect("source dispatch for B");
        assert_eq!(src_b.owner.gateway, "g2");
        state.sync(Some(ctx_a.clone()), true, true);
        assert!(!state.on_source_result(
            &src_b.owner,
            Ok(PreviewSource { text: "<html>".into(), language: "html".into(), truncated: false, binary: false })
        ));
        assert!(state.tabs.get(&ctx_b.key()).unwrap().by_id(tab_b).unwrap().source_data.is_none());
        // Returning to Chat B must NOT be stuck loading; a fresh Source read dispatches cleanly.
        state.sync(Some(ctx_b.clone()), true, true);
        let retry_src_b = state.begin_source_read(&stat_b.owner).expect("fresh source read after returning to B");
        assert!(state.on_source_result(
            &retry_src_b.owner,
            Ok(PreviewSource { text: "<html>ok".into(), language: "html".into(), truncated: false, binary: false })
        ));
        assert_eq!(
            state.current_selected_tab().unwrap().source_data.as_ref().map(|s| s.text.as_str()),
            Some("<html>ok")
        );
    }

    /// Regression (claude M2, agy B4, codex M5): eviction at MAX_PREVIEW_TABS returns evicted ID
    /// for teardown, and disconnect retires all live WebViews and cancels stat polling.
    #[test]
    fn eviction_and_disconnect_retire_webviews() {
        let mut state = PreviewState::default();
        let g = gw("g1", "remote", "wss://gw.example/api/ws", false);
        let ctx = ctx_for(g, "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);

        let mut first_id = 0;
        for i in 0..MAX_PREVIEW_TABS {
            let (id, fx) = state.open_for_chat(
                ctx.key(), &format!("/srv/p/f{i}.html"), None, PreviewProvenance::File, ctx.clone(), true, true, || format!("{i:016x}"),
            );
            if i == 0 { first_id = id; }
            assert!(fx.teardown_tabs.is_empty());
        }
        let (_, fx_13) = state.open_for_chat(
            ctx.key(), "/srv/p/f12.html", None, PreviewProvenance::File, ctx.clone(), true, true, || "f".repeat(16),
        );
        assert_eq!(fx_13.teardown_tabs, vec![(ctx.key(), first_id)]);

        let mut offline = ctx;
        offline.connected = false;
        let disc = state.sync(Some(offline), true, true);
        assert!(disc.teardown_all && disc.cancel_stat && !state.can_run_poll_timer());
    }

    /// Regression (codex B2): web tabs refuse configured & discovered gateway API/dashboard ports.
    #[test]
    fn web_tab_refuses_gateway_api_and_discovered_ports() {
        let local = gw("g1", "remote", "ws://127.0.0.1:8642/api/ws", true);
        let mut ssh = gw("g2", "ssh", "ws://127.0.0.1:0/api/ws", false);
        ssh.ssh_remote_port = Some(9001);
        let mut ctx = ctx_for(local.clone(), "s1", None, Vec::new());
        ctx.all_gateways = vec![local, ssh];
        ctx.discovered_ports = vec![54321];

        let mut tabs = PreviewTabs::default();
        for blocked in ["http://127.0.0.1:8642/", "http://localhost:9001/dashboard", "http://127.0.0.1:54321/"] {
            let (id, _, _) = tabs.open(blocked, None, PreviewProvenance::Address, &ctx, || "0".repeat(16));
            assert!(matches!(tabs.by_id(id).unwrap().kind, PreviewTabKind::Message { .. }), "expected Message for {blocked}");
        }
        let (ok_id, _, _) = tabs.open("http://127.0.0.1:5173/", None, PreviewProvenance::Address, &ctx, || "1".repeat(16));
        assert!(matches!(tabs.by_id(ok_id).unwrap().kind, PreviewTabKind::Web { .. }));
    }

    #[test]
    fn markdown_navigation_reads_source_even_without_stat() {
        let mut state = PreviewState::default();
        let ctx = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", false), "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);
        let token = "0123456789abcdef";
        let (id, _) = state.open_for_chat(ctx.key(), "a.html", None, PreviewProvenance::File, ctx.clone(), true, true, || token.into());
        let initial = state.begin_stat(false).unwrap();
        state.on_stat_ok(&initial.owner, "v1".into());
        let fx = state.on_webview_event(&initial.owner, true, WebViewEventKind::Finished {
            url: preview_scheme_url(token, "notes.md"), title: None, can_go_back: true, can_go_forward: false,
        });
        assert_eq!(fx.teardown_tabs, vec![(ctx.key(), id)]);
        assert!(fx.prepare_and_watch && !state.current_selected_tab().unwrap().uses_webview());
        let stat = state.begin_stat(false).unwrap();
        let ready = state.on_stat_err(&stat.owner, true).load.unwrap();
        assert!(ready.shows_source);
        assert_eq!(state.begin_source_read(&ready.owner).unwrap().path, "/srv/p/notes.md");
    }

    /// Regression (claude m3, agy M5, codex M7+M8): root changes trigger teardown/rebuild (both
    /// in-place and when switching to a background-opened ExactFile chat), and same-origin file
    /// navigation updates address, root relative path, Source target, and watcher.
    #[test]
    fn root_reconciliation_and_same_origin_file_navigation() {
        let mut state = PreviewState::default();
        let g = gw("g1", "remote", "wss://gw.example/api/ws", false);
        let ctx_no_proj = ctx_for(g.clone(), "s1", Some("/srv/proj"), Vec::new());
        state.sync(Some(ctx_no_proj.clone()), true, true);

        let (tab_id, _) = state.open_for_chat(
            ctx_no_proj.key(), "/srv/proj/index.html", None, PreviewProvenance::File, ctx_no_proj.clone(), true, true, || "0123456789abcdef".into(),
        );
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::File { root: PreviewRoot::ExactFile { .. }, .. }));

        // Projects load -> root upgrades from ExactFile to Project and schedules WebView rebuild!
        let ctx_with_proj = ctx_for(g.clone(), "s1", Some("/srv/proj"), vec!["/srv/proj".into()]);
        let sync_up = state.sync(Some(ctx_with_proj.clone()), true, true);
        assert_eq!(sync_up.teardown_tabs, vec![(ctx_with_proj.key(), tab_id)]);
        assert!(matches!(
            state.current_selected_tab().unwrap().kind,
            PreviewTabKind::File { root: PreviewRoot::Project { ref root, .. }, .. } if root == "/srv/proj"
        ));

        // Complete baseline, then simulate same-origin link click to `sub/about.html`.
        let st = state.begin_stat(false).unwrap();
        assert!(state.on_stat_ok(&st.owner, "v1".into()).load.is_some());
        let nav_url = preview_scheme_url("0123456789abcdef", "sub/about.html").unwrap();
        let react = state.on_webview_event(
            &st.owner,
            true,
            WebViewEventKind::Finished { url: Some(nav_url), title: Some("About".into()), can_go_back: true, can_go_forward: false },
        );
        assert!(react.sync_url && react.reconcile_stat);
        let tab = state.current_selected_tab().unwrap();
        assert_eq!(tab.display_address(), "/srv/proj/sub/about.html");
        assert_eq!(tab.label, "about.html");
        assert_eq!(tab.file_watch_target(), Some(("/srv/proj", "/srv/proj/sub/about.html")));
        assert!(tab.can_go_back() && !tab.can_go_forward());

        // Project removed -> narrows back to ExactFile and schedules WebView teardown!
        let sync_down = state.sync(Some(ctx_no_proj), true, true);
        assert_eq!(sync_down.teardown_tabs, vec![(ctx_with_proj.key(), tab_id)]);
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::File { root: PreviewRoot::ExactFile { .. }, .. }));

        // Background chat opened while its gateway was inactive (ExactFile) upgrades on chat switch!
        let g2 = gw("g2", "remote", "wss://gw2.example/api/ws", false);
        let bg_inactive = ctx_for(g2.clone(), "bg", Some("/srv/b"), Vec::new());
        state.open_for_chat(bg_inactive.key(), "/srv/b/app.html", None, PreviewProvenance::File, bg_inactive, false, true, || "fedcba9876543210".into());
        let bg_active = ctx_for(g2, "bg", Some("/srv/b"), vec!["/srv/b".into()]);
        state.sync(Some(bg_active), true, true);
        assert!(matches!(
            state.current_selected_tab().unwrap().kind,
            PreviewTabKind::File { root: PreviewRoot::Project { ref root, .. }, .. } if root == "/srv/b"
        ));
    }

    /// Regression (claude m4, agy M6+M9, codex M6): unified per-tab watch takes baseline before
    /// first read & manual reload, enforces single in-flight stat, keeps stamps across tab switches,
    /// handles transient baseline errors without missing edits, and reloads after failed first load.
    #[test]
    fn stat_watch_lifecycle_baseline_reload_and_tab_switch_stamps() {
        let mut state = PreviewState::default();
        let g = gw("g1", "remote", "wss://gw.example/api/ws", false);
        let ctx = ctx_for(g, "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);

        let (t1, _) = state.open_for_chat(ctx.key(), "/srv/p/a.html", None, PreviewProvenance::File, ctx.clone(), true, true, || "1".repeat(16));
        let s1 = state.begin_stat(false).expect("initial baseline");
        assert_eq!(state.begin_stat(true), None, "cannot dispatch second concurrent stat");
        assert!(state.on_stat_ok(&s1.owner, "a-v1".into()).load.is_some());

        // Switch to Tab 2, load it, then switch back to Tab 1 -> Tab 1 kept its "a-v1" stamp!
        let (t2, _) = state.open_for_chat(ctx.key(), "/srv/p/b.html", None, PreviewProvenance::File, ctx.clone(), true, true, || "2".repeat(16));
        let s2 = state.begin_stat(false).expect("t2 baseline");
        assert!(state.on_stat_ok(&s2.owner, "b-v1".into()).load.is_some());
        assert!(state.select_tab(t1).reconcile_stat);
        assert!(!state.current_selected_tab().unwrap().needs_baseline());
        let reconcile = state.begin_stat(true).expect("reconcile t1");
        let changed = state.on_stat_ok(&reconcile.owner, "a-v2".into());
        assert_eq!(changed.load.as_ref().map(|l| l.owner.generation), Some(2));

        // Manual reload on file tab prepares a fresh baseline BEFORE reloading!
        let reload_fx = state.reload_selected();
        assert!(reload_fx.prepare_and_watch && reload_fx.load.is_none());
        assert!(state.current_selected_tab().unwrap().needs_baseline());
        let s_reload = state.begin_stat(false).expect("pre-reload baseline");
        // Transient error settles baseline so page loads, backs off to 3s, and marks MissedBaseline.
        let err_fx = state.on_stat_err(&s_reload.owner, false);
        assert!(err_fx.load.is_some() && state.poll_interval_ms() == 3_000);
        let s_recover = state.begin_stat(true).expect("recovery poll");
        let recover_fx = state.on_stat_ok(&s_recover.owner, "a-v3".into());
        assert_eq!(recover_fx.load.as_ref().map(|l| l.owner.generation), Some(4));

        // Reload on Web tab after failed provisional load emits `load` with URL (`loadRequest`).
        state.open_for_chat(ctx.key(), "https://example.com/page", None, PreviewProvenance::Address, ctx, true, true, || "3".repeat(16));
        let web_owner = state.current_selected_owner().unwrap();
        state.on_webview_event(&web_owner, true, WebViewEventKind::Failed { message: "offline".into() });
        assert!(state.current_selected_tab().unwrap().error.is_some());
        let web_reload = state.reload_selected();
        assert_eq!(web_reload.load.and_then(|l| l.load_url).as_deref(), Some("https://example.com/page"));
        assert!(state.select_tab(t2).changed);
    }

    /// Regression (agy M7): subresource TooLarge/Unavailable shows notice without destroying page;
    /// entry-document SchemeError sets tab.error.
    #[test]
    fn subresource_scheme_error_does_not_destroy_loaded_page() {
        let mut state = PreviewState::default();
        let g = gw("g1", "remote", "wss://gw.example/api/ws", false);
        let ctx = ctx_for(g, "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);
        state.open_for_chat(ctx.key(), "/srv/p/index.html", None, PreviewProvenance::File, ctx, true, true, || "a".repeat(16));
        let owner = state.current_selected_owner().unwrap();

        state.on_webview_event(&owner, true, WebViewEventKind::SchemeError { is_entry: false, message: "Asset exceeded 16 MB limit.".into() });
        assert_eq!(state.current_selected_tab().unwrap().error, None);
        assert_eq!(state.notice, "Asset exceeded 16 MB limit.");

        state.on_webview_event(&owner, true, WebViewEventKind::SchemeError { is_entry: true, message: "Not found.".into() });
        assert_eq!(state.current_selected_tab().unwrap().error.as_deref(), Some("Not found."));
    }

    /// Regression (agy M8): `write_file` payloads over 64 KB still yield composer Preview chips.
    #[test]
    fn composer_artifacts_keep_write_file_paths_over_64kb_and_respect_cap() {
        let big_html = format!("<html><body>{}</body></html>", "x".repeat(90_000));
        let big_args = serde_json::json!({ "path": "big-report.html", "content": big_html }).to_string();
        assert!(big_args.len() > 64 * 1024);

        let extracted = extract_tool_path_args(&big_args).expect("path extracted from >64KB args");
        assert!(extracted.len() < 128);
        let mut chips = Vec::new();
        merge_tool_preview_artifacts(&mut chips, "write_file", Some(&extracted), "{\"ok\": true}", Some("/srv/proj"));
        assert_eq!(chips.len(), 1);
        assert_eq!((chips[0].id.as_str(), chips[0].label.as_str()), ("/srv/proj/big-report.html", "big-report.html"));

        let rows = serde_json::json!([
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"index-v7.19.html\"}", "content": "ok", "timestamp": 10.0},
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"notes.txt\"}", "content": "ok", "timestamp": 12.0},
            {"role": "tool", "tool_name": "terminal", "content": "{\"output\": \"listening on http://localhost:5173/ and https://example.com\"}", "timestamp": 13.0},
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"/srv/proj/chart.svg\"}", "content": "ok", "timestamp": 14.0},
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"/srv/proj/report.pdf\"}", "content": "ok", "timestamp": 15.0},
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"/srv/proj/extra.html\"}", "content": "ok", "timestamp": 16.0},
        ]);
        let capped = preview_artifacts_from_tool_rows(&rows, Some("/srv/proj"));
        assert_eq!(capped.len(), 5);
        assert_eq!(capped[0].id, "/srv/proj/extra.html");

        let many: Vec<serde_json::Value> = (0..(MAX_COMPOSER_ARTIFACTS + 4))
            .map(|i| {
                serde_json::json!({
                    "role": "tool",
                    "tool_name": "write_file",
                    "tool_args": format!("{{\"path\": \"/srv/proj/page-{i}.html\"}}"),
                    "content": "ok",
                    "timestamp": (i + 1) as f64,
                })
            })
            .collect();
        let capped_many = preview_artifacts_from_tool_rows(&serde_json::Value::Array(many), Some("/srv/proj"));
        assert_eq!(capped_many.len(), MAX_COMPOSER_ARTIFACTS);
    }

    fn shown_labels(chips: &[PreviewArtifactChip], chat: &ChipChat, dismissed: &DismissedChips, gateway: Option<&GatewayConfig>, all: &[GatewayConfig]) -> Vec<(String, bool)> {
        shown_preview_chips(chips, chat, dismissed, gateway, all, &[45319])
            .into_iter()
            .map(|shown| (shown.chip.label, shown.not_forwarded_hint.is_some()))
            .collect()
    }

    /// The owner's report: a P2P chat's row offered its gateway's own API port twice
    /// (`127.0.0.1:45319\` from escaped JSON text, and `127.0.0.1:45319`), and no chip could be closed.
    #[test]
    fn composer_chips_drop_gateway_ports_flag_p2p_non_defaults_and_dismiss_per_chat() {
        let rows = serde_json::json!([
            {"role": "tool", "tool_name": "terminal", "timestamp": 1.0,
             "content": r#"{"output": "API on \"http://127.0.0.1:45319\", docs on http://127.0.0.1:9000/ and the app on http://localhost:3000/"}"#},
            {"role": "tool", "tool_name": "write_file", "tool_args": "{\"path\": \"index.html\"}", "content": "ok", "timestamp": 2.0},
        ]);
        let mut chips = preview_artifacts_from_tool_rows(&rows, Some("/srv/p"));
        let ids: Vec<&str> = chips.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["/srv/p/index.html", "http://127.0.0.1:45319", "http://127.0.0.1:9000", "http://localhost:3000"]);

        let p2p = gw("g-p2p", "p2p", "", false);
        let ssh = gw("g-ssh", "ssh", "ws://127.0.0.1:0/api/ws", false);
        let all = vec![p2p.clone(), ssh.clone()];
        let chat: ChipChat = ("g-p2p".into(), "default".into(), "s1".into());
        let mut dismissed = DismissedChips::default();
        let label = |s: &str, hint: bool| (s.to_owned(), hint);
        // Discovered 45319 never shows; 9000 is outside forward.mjs's defaults, 3000 inside.
        assert_eq!(
            shown_labels(&chips, &chat, &dismissed, Some(&p2p), &all),
            [label("index.html", false), label("127.0.0.1:9000", true), label("localhost:3000", false)]
        );
        let hint = shown_preview_chips(&chips, &chat, &dismissed, Some(&p2p), &all, &[45319])[1].not_forwarded_hint.clone();
        assert_eq!(
            hint.as_deref(),
            Some("Port 9000 isn't in this P2P gateway's default forwarded ports (1313, 3000–3299, 4000–4999, 5000–5199, 5500–5599, 6006, 7860, 8000–8099, 8501, 8888–8890). It may still work if the gateway allows it.")
        );
        // Only a P2P gateway gets the hint; a removed gateway still loses the reserved link.
        assert_eq!(
            shown_labels(&chips, &chat, &dismissed, Some(&ssh), &all),
            [label("index.html", false), label("127.0.0.1:9000", false), label("localhost:3000", false)]
        );
        assert_eq!(shown_labels(&chips, &chat, &dismissed, None, &all).len(), 3);

        // Dismissed in this chat only: by id, per gateway + profile + session.
        dismissed.dismiss(&chat, "http://localhost:3000");
        assert_eq!(shown_labels(&chips, &chat, &dismissed, Some(&p2p), &all), [label("index.html", false), label("127.0.0.1:9000", true)]);
        for other in [
            ("g-p2p".to_owned(), "default".to_owned(), "s2".to_owned()),
            ("g-p2p".to_owned(), "work".to_owned(), "s1".to_owned()),
            ("g-ssh".to_owned(), "default".to_owned(), "s1".to_owned()),
        ] {
            assert_eq!(shown_labels(&chips, &other, &dismissed, Some(&p2p), &all).len(), 3, "{other:?} keeps its chip");
        }
        // The same page named again stays dismissed; a new one shows.
        merge_tool_preview_artifacts(&mut chips, "terminal", None, "{\"output\": \"http://localhost:3000 and http://localhost:3001\"}", Some("/srv/p"));
        let labels: Vec<String> = shown_labels(&chips, &chat, &dismissed, Some(&p2p), &all).into_iter().map(|(l, _)| l).collect();
        assert_eq!(labels, ["localhost:3001", "index.html", "127.0.0.1:9000"]);
    }

    #[test]
    fn a_chip_click_closes_the_tab_it_shows_and_opens_it_otherwise() {
        let mut state = PreviewState::default();
        let p2p = gw("g-p2p", "p2p", "", false);
        let ctx = ctx_for(p2p.clone(), "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        let key = ctx.key();
        state.sync(Some(ctx.clone()), true, true);
        assert_eq!(state.tab_showing(&key, "http://localhost:3000/", PreviewProvenance::Address), None, "nothing open");

        let (web, _) = state.open_for_chat(key.clone(), "http://localhost:3000/", None, PreviewProvenance::Address, ctx.clone(), true, true, || "1".repeat(16));
        assert_eq!(state.tab_showing(&key, "http://localhost:3000", PreviewProvenance::Address), Some(web), "the same page however spelled");
        let (file, _) = state.open_for_chat(key.clone(), "index.html", None, PreviewProvenance::File, ctx.clone(), true, true, || "2".repeat(16));
        assert_eq!(state.tab_showing(&key, "/srv/p/index.html", PreviewProvenance::File), Some(file));
        assert_eq!(state.tab_showing(&key, "http://localhost:3000/", PreviewProvenance::Address), None, "open behind another tab: a click shows it");

        let other = ctx_for(p2p, "s2", None, Vec::new());
        assert_eq!(state.tab_showing(&other.key(), "/srv/p/index.html", PreviewProvenance::File), None, "another chat's chip");
        state.sync(Some(ctx.clone()), false, true);
        assert_eq!(state.tab_showing(&key, "/srv/p/index.html", PreviewProvenance::File), None, "a hidden pane shows nothing");
        state.sync(Some(ctx), true, true);
        state.close_tab(file);
        assert_eq!(state.tab_showing(&key, "/srv/p/index.html", PreviewProvenance::File), None);
        assert_eq!(state.tab_showing(&key, "http://localhost:3000/", PreviewProvenance::Address), Some(web));
    }

    #[test]
    fn markdown_link_classification_and_budget() {
        assert_eq!(classify_markdown_link("https://example.com/docs"), Some(MarkdownLinkKind::Web("https://example.com/docs".into())));
        assert_eq!(
            classify_markdown_link("#media:%2Fsrv%2Fapp%2Findex-v7.19.html"),
            Some(MarkdownLinkKind::Preview { target: "/srv/app/index-v7.19.html".into(), provenance: PreviewProvenance::File })
        );
        assert_eq!(
            classify_markdown_link("index-v7.19.html"),
            Some(MarkdownLinkKind::Preview { target: "index-v7.19.html".into(), provenance: PreviewProvenance::File })
        );
        for blocked in ["file:///etc/passwd", "#media:file%3A%2F%2F%2Fetc%2Fpasswd", "#preview:javascript:alert(1)", "javascript:alert(1)", "../etc/passwd"] {
            assert_eq!(classify_markdown_link(blocked), None, "{blocked}");
        }
        let budget = LoadBudget::new(100);
        assert!(budget.try_charge(60) && budget.try_charge(40) && !budget.try_charge(1));
    }

    #[test]
    fn deduped_open_replaces_stale_message_after_runs_on_this_mac_changes() {
        let mut state = PreviewState::default();
        let off = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", false), "s1", None, Vec::new());
        let on = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", true), "s1", None, Vec::new());
        state.sync(Some(off.clone()), true, true);
        let (id, _) = state.open_for_chat(off.key(), "http://localhost:5173", None, PreviewProvenance::Address, off.clone(), true, true, || "1".repeat(16));
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::Message { .. }));
        let (id_on, fx_on) = state.open_for_chat(on.key(), "http://localhost:5173", None, PreviewProvenance::Address, on.clone(), true, true, || "2".repeat(16));
        assert_eq!((id_on, fx_on.teardown_tabs), (id, vec![(on.key(), id)]));
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::Web { ref url, .. } if url == "http://localhost:5173/"));
        let (id_off, fx_off) = state.open_for_chat(off.key(), "http://localhost:5173", None, PreviewProvenance::Address, off.clone(), true, true, || "3".repeat(16));
        assert_eq!((id_off, fx_off.teardown_tabs), (id, vec![(off.key(), id)]));
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::Message { .. }));
    }

    #[test]
    fn markdown_modes_are_native_and_per_tab() {
        let mut state = PreviewState::default();
        let ctx = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", false), "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);
        let open = |state: &mut PreviewState, name: &str| {
            state.open_for_chat(ctx.key(), name, None, PreviewProvenance::File, ctx.clone(), true, true, || "a".repeat(16));
            state.current_selected_tab().unwrap().clone()
        };
        let md = open(&mut state, "notes.md");
        assert!(md.can_toggle_source() && !md.shows_source() && !md.uses_webview());
        assert!(state.toggle_mode(PreviewMode::Source).changed);
        let html = open(&mut state, "index.html");
        assert!(html.can_toggle_source() && html.uses_webview());
        assert!(!open(&mut state, "notes.txt").can_toggle_source());
        let again = open(&mut state, "notes.md");
        assert!(again.id == md.id && again.shows_source());
        assert!(state.toggle_mode(PreviewMode::Preview).changed);
        let stat = state.begin_stat(false).unwrap();
        let load = state.on_stat_ok(&stat.owner, "v1".into()).load.unwrap();
        assert!(state.begin_source_read(&load.owner).is_some());
        assert!(state.on_source_result(&load.owner, Ok(PreviewSource {
            text: "# Start".into(), language: "markdown".into(), truncated: true, binary: false,
        })));
        let capped = state.current_selected_tab().unwrap();
        assert!(capped.shows_source() && !capped.can_toggle_source());
    }

    #[test]
    fn source_auto_reload_cancels_in_flight_read_on_stat_change() {
        let mut state = PreviewState::default();
        let ctx = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", false), "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(ctx.clone()), true, true);
        state.open_for_chat(ctx.key(), "/srv/p/notes.txt", None, PreviewProvenance::File, ctx, true, true, || "a".repeat(16));
        let s1 = state.begin_stat(false).unwrap();
        let l1 = state.on_stat_ok(&s1.owner, "v1".into()).load.unwrap();
        let src1 = state.begin_source_read(&l1.owner).unwrap();
        let poll = state.begin_stat(true).unwrap();
        let changed = state.on_stat_ok(&poll.owner, "v2".into());
        let l2 = changed.load.unwrap();
        assert!(l1.shows_source && changed.cancel_source && l2.owner.generation == 2);
        let src2 = state.begin_source_read(&l2.owner).unwrap();
        let src = |t: &str| Ok(PreviewSource { text: t.into(), language: "text".into(), truncated: false, binary: false });
        assert!(!state.on_source_result(&src1.owner, src("stale")) && state.on_source_result(&src2.owner, src("fresh v2")));
        assert_eq!(state.current_selected_tab().unwrap().source_data.as_ref().map(|s| s.text.as_str()), Some("fresh v2"));
    }

    #[test]
    fn paused_gateway_tears_down_preview_and_blocks_stat_and_source() {
        let mut state = PreviewState::default();
        let live = ctx_for(gw("g1", "remote", "wss://gw.example/api/ws", false), "s1", Some("/srv/p"), vec!["/srv/p".into()]);
        state.sync(Some(live.clone()), true, true);
        state.open_for_chat(live.key(), "/srv/p/index.html", None, PreviewProvenance::File, live.clone(), true, true, || "a".repeat(16));
        let base = state.begin_stat(false).unwrap();
        assert!(state.on_stat_ok(&base.owner, "v1".into()).load.is_some());
        assert!(state.can_run_poll_timer());

        // Even if `connected` were stale-true, `gateway.paused` must tear down & block all reads.
        let mut paused = live.clone();
        paused.gateway.paused = true;
        let fx = state.sync(Some(paused), true, true);
        assert!(fx.teardown_all && fx.cancel_stat && fx.cancel_source && !fx.reconcile_stat);
        assert!(!state.can_run_poll_timer());
        assert!(state.begin_stat(false).is_none());
        assert!(state.begin_stat(true).is_none());
        assert!(state.reload_selected().load.is_none());
        state.toggle_mode(PreviewMode::Source);
        let owner = state.current_selected_owner().unwrap();
        assert!(state.begin_source_read(&owner).is_none());
    }

    #[test]
    fn desktop_p2p_dev_server_preview_forwards_pins_releases_and_leaves_ssh_planned() {
        let mut state = PreviewState::default();
        let p2p_gw = gw("g-p2p", "p2p", "", false);
        let ssh_gw = gw("g-ssh", "ssh", "ws://127.0.0.1:0/api/ws", false);
        let mut ctx_p2p = ctx_for(p2p_gw.clone(), "s1", None, Vec::new());
        ctx_p2p.all_gateways = vec![p2p_gw.clone(), ssh_gw.clone()];
        ctx_p2p.discovered_ports = vec![54321];
        state.sync(Some(ctx_p2p.clone()), true, true);

        // 1. Desktop SSH loopback stays on the "planned" Message card (D1: NO desktop SSH).
        let ctx_ssh = ctx_for(ssh_gw, "s-ssh", None, Vec::new());
        let mut ssh_tabs = PreviewTabs::default();
        let (ssh_id, _, _) = ssh_tabs.open("http://localhost:5173/", None, PreviewProvenance::Address, &ctx_ssh, || "0".repeat(16));
        assert!(
            matches!(ssh_tabs.by_id(ssh_id).unwrap().kind, PreviewTabKind::Message { ref body, .. } if body.contains("SSH port forwarding on desktop is planned")),
            "desktop SSH forwarding must remain out of scope"
        );

        // 2. Reserved port checked against ORIGINAL target BEFORE P2P forwarding (D6).
        let (res_id, _) = state.open_for_chat(
            ctx_p2p.key(), "http://localhost:54321/", None, PreviewProvenance::Address, ctx_p2p.clone(), true, true, || "1".repeat(16),
        );
        assert!(matches!(state.current_selected_tab().unwrap().kind, PreviewTabKind::Message { ref title, .. } if title.contains("gateway port")));
        state.close_tab(res_id);

        // 3. https://localhost on P2P produces explicit unsupported message without mangling scheme.
        let (https_id, _) = state.open_for_chat(
            ctx_p2p.key(), "https://localhost:5173/app", None, PreviewProvenance::Address, ctx_p2p.clone(), true, true, || "2".repeat(16),
        );
        assert!(matches!(
            state.current_selected_tab().unwrap().kind,
            PreviewTabKind::Message { ref address, ref body, .. }
                if address == "https://localhost:5173/app" && body.contains("HTTPS dev servers aren't supported over P2P yet")
        ));
        state.close_tab(https_id);

        // 4. P2P localhost / 127.0.0.1 / [::1] forward cleanly, keep logical address on nav, and release when last tab closes.
        let (t1, _) = state.open_for_chat(
            ctx_p2p.key(), "http://localhost:5173/app?x=1", None, PreviewProvenance::Address, ctx_p2p.clone(), true, true, || "3".repeat(16),
        );
        let req1 = state.begin_forward().expect("pending forward request");
        assert_eq!(req1.remote_port, 5173);
        let (accepted, fx1) = state.on_forward_ok(&req1.owner, 61234);
        assert!(accepted && fx1.changed);
        let tab1 = state.current_selected_tab().unwrap();
        assert_eq!(tab1.origin().as_deref(), Some("http://127.0.0.1:61234"));
        assert_eq!(tab1.webview_load_url().as_deref(), Some("http://127.0.0.1:61234/app?x=1"));
        assert_eq!(tab1.display_address(), "http://localhost:5173/app?x=1");

        // Same-origin WebView navigation updates logical display address without exposing 127.0.0.1:<local>.
        state.on_webview_event(
            &req1.owner,
            true,
            WebViewEventKind::Finished {
                url: Some("http://127.0.0.1:61234/settings?tab=2".into()),
                title: Some("Settings".into()),
                can_go_back: true,
                can_go_forward: false,
            },
        );
        assert_eq!(state.current_selected_tab().unwrap().display_address(), "http://localhost:5173/settings?tab=2");
        // Reloading a navigated forwarded page reloads the current route rather than jumping back.
        let nav_reload = state.reload_selected();
        assert_eq!(
            nav_reload.load.as_ref().and_then(|l| l.load_url.as_deref()),
            Some("http://127.0.0.1:61234/settings?tab=2")
        );
        // Reload after a WebView error clears the cached forward entry before re-forwarding.
        let ready_owner = state.current_selected_owner().unwrap();
        state.on_webview_event(&ready_owner, true, WebViewEventKind::Failed { message: "connection refused".into() });
        let err_reload = state.reload_selected();
        assert_eq!(err_reload.release_forwards, vec![("g-p2p".into(), 5173)]);
        assert!(err_reload.prepare_and_watch);
        let re_req = state.begin_forward().expect("re-forward after error");
        assert!(state.on_forward_ok(&re_req.owner, 61234).0);

        // Second tab on same port 5173 shares the port; closing first tab must NOT release 5173.
        let (t2, _) = state.open_for_chat(
            ctx_p2p.key(), "[::1]:5173/other", None, PreviewProvenance::Address, ctx_p2p.clone(), true, true, || "4".repeat(16),
        );
        let req2 = state.begin_forward().unwrap();
        assert!(state.on_forward_ok(&req2.owner, 61234).0);
        let close1 = state.close_tab(t1);
        assert!(close1.release_forwards.is_empty(), "port still used by second tab");

        // Navigating second tab away releases port 5173!
        let (_, nav_fx) = state.submit_url("https://example.com/docs", || "5".repeat(16));
        assert_eq!(nav_fx.release_forwards, vec![("g-p2p".into(), 5173)]);
        state.close_tab(t2);

        // 5. Error handling + retry + stale completion rejection on pause/close.
        let (t3, _) = state.open_for_chat(
            ctx_p2p.key(), "127.0.0.1:3000", None, PreviewProvenance::Address, ctx_p2p.clone(), true, true, || "6".repeat(16),
        );
        let req3 = state.begin_forward().unwrap();
        state.on_forward_err(&req3.owner, "This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p".into());
        assert_eq!(
            state.current_selected_tab().unwrap().error.as_deref(),
            Some("This gateway's P2P server is too old for dev-server preview; upgrade hermes-p2p")
        );
        // Reload resets Failed -> Pending.
        let reload_fx = state.reload_selected();
        assert!(reload_fx.prepare_and_watch);
        let req3_retry = state.begin_forward().unwrap();
        // Gateway pauses mid-flight -> stale completion must return accepted=false so caller releases lease.
        let inv_fx = state.invalidate_gateway_forwards("g-p2p");
        assert!(inv_fx.cancel_forward && inv_fx.drop_forwards_gateway.as_deref() == Some("g-p2p"));
        let (stale_accepted, _) = state.on_forward_ok(&req3_retry.owner, 62000);
        assert!(!stale_accepted, "stale forward completion after pause/disconnect must be rejected");
        state.close_tab(t3);
    }

    #[test]
    fn preview_chip_icons_map_by_type_and_globe_only_for_urls() {
        for path in ["index.html", "a.HTM", "app.js", "style.css", "main.ts", "view.tsx"] {
            assert_eq!(preview_chip_icon(PreviewProvenance::File, path), "code", "{path}");
        }
        for path in ["README.md", "notes.txt", "report.PDF"] {
            assert_eq!(preview_chip_icon(PreviewProvenance::File, path), "file-text", "{path}");
        }
        for path in ["a.png", "b.jpg", "c.jpeg", "d.gif", "e.svg", "f.webp"] {
            assert_eq!(preview_chip_icon(PreviewProvenance::File, path), "image", "{path}");
        }
        assert_eq!(preview_chip_icon(PreviewProvenance::File, "archive.bin"), "file");
        assert_eq!(preview_chip_icon(PreviewProvenance::Address, "http://localhost:5173/index.html"), "globe");
    }

    #[test]
    fn preview_strip_layout_disambiguates_only_shown_clashes_and_computes_overflow() {
        let mk = |id: &str, target: &str, label: &str, provenance: PreviewProvenance| ShownChip {
            chip: PreviewArtifactChip {
                id: id.into(),
                target: target.into(),
                label: label.into(),
                provenance,
            },
            not_forwarded_hint: None,
        };
        let shown = vec![
            mk("1", "/srv/bot-face/index.html", "index.html", PreviewProvenance::File),
            mk("2", "/srv/app-mockups/index.html", "index.html", PreviewProvenance::File),
            mk("3", "/srv/app-mockups/notes/home-faces.md", "home-faces.md", PreviewProvenance::File),
            mk("4", "http://localhost:5173", "localhost:5173", PreviewProvenance::Address),
            // 5th item is behind "+2 more" and shares "home-faces.md", which must NOT disambiguate the single shown "home-faces.md".
            mk("5", "/srv/other/home-faces.md", "home-faces.md", PreviewProvenance::File),
            mk("6", "/srv/jobs/chip-states.png", "chip-states.png", PreviewProvenance::File),
        ];
        let layout = preview_strip_layout(shown.clone(), strip_chip_limit(780.0));
        assert_eq!(layout.visible.len(), 4);
        assert_eq!(layout.overflow_count, 2);
        assert_eq!(layout.all.len(), 6);
        assert_eq!(layout.visible[0].disambiguator.as_deref(), Some("bot-face"));
        assert_eq!(layout.visible[1].disambiguator.as_deref(), Some("app-mockups"));
        assert_eq!(layout.visible[2].disambiguator, None);
        assert_eq!(layout.visible[3].disambiguator, None);
        assert_eq!(layout.visible[0].icon, "code");
        assert_eq!(layout.visible[2].icon, "file-text");
        assert_eq!(layout.visible[3].icon, "globe");
        assert_eq!(layout.all[5].icon, "image");
        assert_eq!(layout.all[2].folder.as_deref(), Some("/srv/app-mockups/notes"));

        // Narrow width shows fewer chips and increases overflow.
        let narrow = preview_strip_layout(shown, strip_chip_limit(520.0));
        assert_eq!(narrow.visible.len(), 2);
        assert_eq!(narrow.overflow_count, 4);
    }

    #[test]
    fn dismiss_all_clears_only_target_chat() {
        let mut dismissed = DismissedChips::default();
        let c1: ChipChat = ("g1".into(), "default".into(), "s1".into());
        let c2: ChipChat = ("g1".into(), "default".into(), "s2".into());
        dismissed.dismiss_all(&c1, ["a".into(), "b".into()]);
        assert!(dismissed.is_dismissed(&c1, "a"));
        assert!(dismissed.is_dismissed(&c1, "b"));
        assert!(!dismissed.is_dismissed(&c2, "a"));
    }
}
