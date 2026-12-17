//! GPUI adapter and view for the right-rail Preview pane.
//! All tab routing, ownership fencing, root reconciliation, and `/api/fs/stat` watch state lives
//! in the portable-tested `preview_model::PreviewState`; this module only bridges GPUI, WebKit
//! (`PreviewWebView`), and the gateway worker (`Request::PreviewStat` + `Work::Read`).

use std::{collections::HashMap, sync::Arc, time::Duration};

use gpui::{
    AnyElement, AnyWindowHandle, ClipboardItem, Context, Entity, EventEmitter, FontWeight, Render,
    SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use tokio::sync::{
    Semaphore,
    mpsc::{self, UnboundedSender},
    oneshot,
};

use crate::{
    code_view::CodeView,
    composer::{Composer, ComposerEvent},
    gateway::Request,
    markdown,
    preview_model::{
        ChatKey, LoadBudget, LoadReady, MAX_CONCURRENT_SCHEME_READS, MAX_LOAD_TOTAL_BYTES,
        MessageAction, PreviewContext, PreviewEffects, PreviewMode, PreviewOwner,
        PreviewProvenance, PreviewSource, PreviewState, PreviewTab, PreviewTabKind,
    },
    preview_view::{FileSchemeBinding, PreviewWebView, WebViewEvent},
    theme,
    workspace::{Data, Target, Work, next_request_id},
};

pub enum PreviewPaneEvent {
    ClosePane,
}

#[derive(Clone, PartialEq, Eq)]
enum WebViewBindingKey {
    File {
        gateway: String,
        profile: String,
        session: String,
        token: String,
        confine_root: String,
        exact_file: Option<String>,
    },
    Web { origin: String },
}

struct LiveWebView {
    generation: u64,
    binding_key: WebViewBindingKey,
    view: PreviewWebView,
}

pub struct PreviewPane {
    requests: UnboundedSender<Request>,
    state: PreviewState,
    webviews: HashMap<(ChatKey, u64), LiveWebView>,
    preview_url: Entity<Composer>,
    preview_url_synced: String,
    window_handle: Option<AnyWindowHandle>,
    stat_poller: Option<Task<()>>,
    stat_request: Option<Task<()>>,
    forward_request: Option<Task<()>>,
    active_forwards: HashMap<(String, u16), hermes_core::SshPreview>,
    markdown_cache: Option<(String, u64, Vec<markdown::Block>)>,
    pending_source: Option<(u64, PreviewOwner)>,
    source_view: Option<((ChatKey, u64, u64), Entity<CodeView>)>,
    webview_events_tx: UnboundedSender<WebViewEvent>,
    _webview_events_task: Task<()>,
    _url_sub: Subscription,
}

impl EventEmitter<PreviewPaneEvent> for PreviewPane {}

impl PreviewPane {
    pub fn new(requests: UnboundedSender<Request>, window: Option<&Window>, cx: &mut Context<Self>) -> Self {
        let preview_url = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.bare = true;
            input.submit_enabled = true;
            input.set_placeholder("Enter URL or gateway file path…");
            input
        });
        let url_sub = cx.subscribe(&preview_url, |this, _, ComposerEvent::Submit(raw), cx| {
            let trimmed = raw.trim().to_owned();
            if !trimmed.is_empty() {
                this.submit_url(trimmed, cx);
            }
        });
        let (webview_events_tx, mut webview_events_rx) = mpsc::unbounded_channel();
        let webview_events_task = cx.spawn(async move |this, cx| {
            while let Some(event) = webview_events_rx.recv().await {
                if this.update(cx, |this, cx| this.handle_webview_event(event, cx)).is_err() {
                    break;
                }
            }
        });
        let mut state = PreviewState::default();
        state.window_active = window.map_or(true, |w| w.is_window_active());
        Self {
            requests,
            state,
            webviews: HashMap::new(),
            preview_url,
            preview_url_synced: String::new(),
            window_handle: window.map(|w| w.window_handle()),
            stat_poller: None,
            stat_request: None,
            forward_request: None,
            active_forwards: HashMap::new(),
            markdown_cache: None,
            pending_source: None,
            source_view: None,
            webview_events_tx,
            _webview_events_task: webview_events_task,
            _url_sub: url_sub,
        }
    }

    pub fn has_context(&self) -> bool {
        self.state.ctx.is_some()
    }

    pub fn active_code_view(&self) -> Option<Entity<CodeView>> {
        let tab = self.state.current_selected_tab()?;
        if !tab.shows_source() {
            return None;
        }
        let key = self.state.ctx.as_ref()?.key();
        let desired = (key, tab.id, tab.generation);
        self.source_view.as_ref().and_then(|(k, v)| (*k == desired).then(|| v.clone()))
    }

    pub fn sync(&mut self, ctx: Option<PreviewContext>, pane_visible: bool, window_active: bool, cx: &mut Context<Self>) {
        let fx = self.state.sync(ctx, pane_visible, window_active);
        self.apply(fx, cx);
    }

    pub fn set_visibility(&mut self, pane_visible: bool, window_active: bool, cx: &mut Context<Self>) {
        let ctx = self.state.ctx.clone();
        self.sync(ctx, pane_visible, window_active, cx);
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
        cx: &mut Context<Self>,
    ) {
        let (_, fx) = self.state.open_for_chat(key, raw, label, provenance, ctx, reveal, pane_visible, new_preview_token);
        self.apply(fx, cx);
    }

    pub fn markdown_document(&self, token: &str) -> Option<&str> {
        let tab = self.state.current_selected_tab()?;
        match &tab.kind {
            PreviewTabKind::File { path, token: current, .. } if current == token && tab.is_markdown() => Some(path),
            _ => None,
        }
    }

    pub fn open_current_file(&mut self, path: &str, pane_visible: bool, cx: &mut Context<Self>) {
        if let Some(ctx) = self.state.ctx.clone() {
            let key = ctx.key();
            self.open_for_chat(key, path, None, PreviewProvenance::File, ctx, true, pane_visible, cx);
        }
    }

    pub fn close_matching(&mut self, key: &ChatKey, matching_url: &str, cx: &mut Context<Self>) {
        let fx = self.state.close_matching(key, matching_url);
        self.apply(fx, cx);
    }

    pub fn tab_showing(&self, key: &ChatKey, raw: &str, provenance: PreviewProvenance) -> Option<u64> {
        self.state.tab_showing(key, raw, provenance)
    }

    pub fn close_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let fx = self.state.close_tab(tab_id);
        self.apply(fx, cx);
    }

    pub fn drop_gateway(&mut self, gateway: &str, cx: &mut Context<Self>) {
        let fx = self.state.drop_gateway(gateway);
        self.apply(fx, cx);
    }

    pub fn drop_chat(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        let fx = self.state.drop_chat(key);
        self.apply(fx, cx);
    }

    pub fn invalidate_gateway_forwards(&mut self, gateway: &str, cx: &mut Context<Self>) {
        let fx = self.state.invalidate_gateway_forwards(gateway);
        self.apply(fx, cx);
    }

    pub fn teardown_all(&mut self) {
        self.markdown_cache = None;
        self.stat_poller = None;
        self.stat_request = None;
        self.forward_request = None;
        self.pending_source = None;
        self.source_view = None;
        for ((gateway, _), lease) in self.active_forwards.drain() {
            let _ = self.requests.send(Request::ReleasePreview { gateway, lease });
        }
        self.teardown_all_webviews();
    }

    pub fn reconcile_watch(&mut self, cx: &mut Context<Self>) {
        self.dispatch_stat(true, cx);
    }

    pub fn reload_selected(&mut self, cx: &mut Context<Self>) {
        let fx = self.state.reload_selected();
        self.apply(fx, cx);
    }

    /// Consumes a `Work::Read` reply if `id` belongs to this PreviewPane's Source request.
    /// Returns `Some(result)` unchanged for regular `Workspace` rail requests.
    pub fn try_receive_source(&mut self, id: u64, result: Result<Data, String>, cx: &mut Context<Self>) -> Option<Result<Data, String>> {
        if self.pending_source.as_ref().map(|(pid, _)| *pid) != Some(id) {
            return Some(result);
        }
        let (_, owner) = self.pending_source.take()?;
        let mapped = match result {
            Ok(Data::File(f)) => Ok(PreviewSource { text: f.text, language: f.language, truncated: f.truncated, binary: f.binary }),
            Ok(_) => Err("Unexpected workspace response for Source view.".into()),
            Err(err) => Err(err),
        };
        if self.state.on_source_result(&owner, mapped) {
            cx.notify();
        }
        None
    }

    fn apply(&mut self, fx: PreviewEffects, cx: &mut Context<Self>) {
        if let Some((token, generation, _)) = &self.markdown_cache
            && !self.state.current_selected_tab().is_some_and(|tab| {
                tab.generation == *generation &&
                    matches!(&tab.kind, PreviewTabKind::File { token: current, .. } if current == token)
            })
        {
            self.markdown_cache = None;
        }
        if fx.teardown_all {
            self.teardown_all_webviews();
            self.source_view = None;
        }
        if let Some(gw) = fx.drop_webviews_gateway {
            self.retain_webviews(|(k, _)| k.0 != gw);
            if self.source_view.as_ref().is_some_and(|((k, _, _), _)| k.0 == gw) {
                self.source_view = None;
            }
        }
        if let Some(chat) = fx.drop_webviews_chat {
            self.retain_webviews(|(k, _)| *k != chat);
            if self.source_view.as_ref().is_some_and(|((k, _, _), _)| *k == chat) {
                self.source_view = None;
            }
        }
        for (key, id) in fx.teardown_tabs {
            self.teardown_tab_webview(&key, id);
            if self.source_view.as_ref().is_some_and(|((k, tid, _), _)| *k == key && *tid == id) {
                self.source_view = None;
            }
        }
        if fx.cancel_stat {
            self.stat_request = None;
        }
        if fx.cancel_source {
            self.pending_source = None;
        }
        if fx.cancel_forward {
            self.forward_request = None;
        }
        if let Some(gw) = fx.drop_forwards_gateway {
            self.active_forwards.retain(|(gateway, _), _| gateway != &gw);
        }
        for (gateway, port) in fx.release_forwards {
            if let Some(lease) = self.active_forwards.remove(&(gateway.clone(), port)) {
                let _ = self.requests.send(Request::ReleasePreview { gateway, lease });
            }
        }
        if fx.stop_poll {
            self.stat_poller = None;
        }
        if let Some(url) = fx.open_external && let Some(handle) = self.window_handle {
            let _ = handle.update(cx, |_, window, cx| crate::links::open(&url, window, cx));
        }
        if fx.reset_url_cache {
            self.preview_url_synced.clear();
        }
        if fx.sync_url {
            self.sync_url_input(cx);
        }
        if let Some(ready) = fx.load {
            self.apply_load_ready(ready, cx);
        }
        if fx.prepare_and_watch {
            self.prepare_selected_and_watch(fx.reconcile_stat, cx);
        } else if fx.reconcile_stat {
            self.dispatch_stat(true, cx);
            self.sync_poll_timer(cx);
        } else if fx.sync_poll {
            self.sync_poll_timer(cx);
        }
        if fx.changed {
            cx.notify();
        }
    }

    fn teardown_all_webviews(&mut self) {
        for (_, mut live) in self.webviews.drain() {
            live.view.teardown();
        }
    }

    fn teardown_tab_webview(&mut self, key: &ChatKey, tab_id: u64) {
        if let Some(mut live) = self.webviews.remove(&(key.clone(), tab_id)) {
            live.view.teardown();
        }
    }

    fn retain_webviews(&mut self, keep: impl Fn(&(ChatKey, u64)) -> bool) {
        let drop_keys: Vec<_> = self.webviews.keys().filter(|k| !keep(k)).cloned().collect();
        for key in drop_keys {
            if let Some(mut live) = self.webviews.remove(&key) {
                live.view.teardown();
            }
        }
    }

    fn sync_url_input(&mut self, cx: &mut Context<Self>) {
        let desired = self.state.current_selected_tab().map(|t| t.display_address().to_owned()).unwrap_or_default();
        if desired != self.preview_url_synced {
            self.preview_url_synced = desired.clone();
            self.preview_url.update(cx, |input, cx| input.restore_draft(desired, cx));
        }
    }

    fn submit_url(&mut self, raw: String, cx: &mut Context<Self>) {
        let (desired, fx) = self.state.submit_url(&raw, new_preview_token);
        if let Some(desired) = desired {
            // `Composer::submit_current` clears itself right after emitting Submit, so defer restore.
            self.preview_url_synced = desired.clone();
            let input = self.preview_url.clone();
            cx.defer(move |cx| input.update(cx, |input, cx| input.restore_draft(desired, cx)));
        }
        self.apply(fx, cx);
    }

    fn step_history(&mut self, back: bool) {
        if let Some(owner) = self.state.current_selected_owner()
            && let Some(live) = self.webviews.get(&(owner.chat_key(), owner.tab_id))
        {
            if back { live.view.go_back(); } else { live.view.go_forward(); }
        }
    }

    fn prepare_selected_and_watch(&mut self, force_reconcile: bool, cx: &mut Context<Self>) {
        self.state.settle_unsupported_baseline();
        let needs_baseline = self.state.current_selected_tab().is_some_and(PreviewTab::needs_baseline);
        if needs_baseline || force_reconcile {
            self.dispatch_stat(force_reconcile, cx);
        }
        self.dispatch_forward_if_needed(cx);
        if let Some(owner) = self.state.current_selected_owner() {
            self.dispatch_source_if_needed(&owner, cx);
        }
        self.sync_poll_timer(cx);
    }

    fn dispatch_forward_if_needed(&mut self, cx: &mut Context<Self>) {
        let Some(req) = self.state.begin_forward() else { return };
        let key = (req.owner.gateway.clone(), req.remote_port);
        if let Some(existing) = self.active_forwards.get(&key).cloned() {
            let (_, fx) = self.state.on_forward_ok(&req.owner, existing.local_port);
            self.apply(fx, cx);
            return;
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .requests
            .send(Request::ForwardPreview {
                gateway: req.owner.gateway.clone(),
                remote_port: req.remote_port,
                reply: reply_tx,
            })
            .is_err()
        {
            let fx = self.state.on_forward_err(&req.owner, "The gateway worker stopped.".into());
            self.apply(fx, cx);
            return;
        }
        let owner = req.owner;
        let remote_port = req.remote_port;
        self.forward_request = Some(cx.spawn(async move |this, cx| {
            let outcome = reply_rx.await;
            let _ = this.update(cx, |this, cx| {
                this.forward_request = None;
                match outcome {
                    Ok(Ok(lease)) => {
                        let (accepted, fx) = this.state.on_forward_ok(&owner, lease.local_port);
                        let key = (owner.gateway.clone(), remote_port);
                        if accepted && !this.active_forwards.contains_key(&key) {
                            this.active_forwards.insert(key, lease);
                        } else {
                            let _ = this.requests.send(Request::ReleasePreview {
                                gateway: owner.gateway.clone(),
                                lease,
                            });
                        }
                        this.apply(fx, cx);
                    }
                    Ok(Err(message)) => {
                        let fx = this.state.on_forward_err(&owner, message);
                        this.apply(fx, cx);
                    }
                    Err(_) => {
                        let fx = this.state.on_forward_err(&owner, "The preview forward request was cancelled.".into());
                        this.apply(fx, cx);
                    }
                }
            });
        }));
        cx.notify();
    }

    fn dispatch_source_if_needed(&mut self, owner: &PreviewOwner, cx: &mut Context<Self>) {
        let Some(req) = self.state.begin_source_read(owner) else { return };
        let id = next_request_id();
        let target = Target {
            gateway: req.owner.gateway.clone(),
            session: req.owner.session.clone(),
            profile: req.owner.profile.clone(),
            root: Some(req.root),
        };
        if self.requests.send(Request::Workspace { id, target, work: Work::Read(req.path) }).is_ok() {
            self.pending_source = Some((id, req.owner));
        } else {
            self.state.on_source_result(&req.owner, Err("The gateway worker stopped.".into()));
        }
        cx.notify();
    }

    fn apply_load_ready(&mut self, ready: LoadReady, cx: &mut Context<Self>) {
        if ready.shows_source {
            self.dispatch_source_if_needed(&ready.owner, cx);
        } else if let Some(live) = self.webviews.get_mut(&(ready.owner.chat_key(), ready.owner.tab_id))
            && live.generation != ready.owner.generation
            && let Some(url) = ready.load_url
        {
            live.generation = ready.owner.generation;
            live.view.reload_url(ready.owner.generation, &url);
        }
    }

    fn sync_poll_timer(&mut self, cx: &mut Context<Self>) {
        if !self.state.can_run_poll_timer() {
            self.stat_poller = None;
            return;
        }
        if self.stat_poller.is_some() {
            return;
        }
        self.stat_poller = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(delay_ms) = this.update(cx, |this, _| this.state.poll_interval_ms()) else { break };
                cx.background_executor().timer(Duration::from_millis(delay_ms)).await;
                let keep_going = this.update(cx, |this, cx| {
                    if !this.state.can_run_poll_timer() {
                        this.stat_poller = None;
                        return false;
                    }
                    this.dispatch_stat(true, cx);
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn dispatch_stat(&mut self, poll_if_ready: bool, cx: &mut Context<Self>) {
        let Some(req) = self.state.begin_stat(poll_if_ready) else { return };
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .requests
            .send(Request::PreviewStat {
                gateway: req.owner.gateway.clone(),
                profile: req.owner.profile.clone(),
                session: req.owner.session.clone(),
                root: req.root,
                path: req.path,
                reply: reply_tx,
            })
            .is_err()
        {
            let fx = self.state.on_stat_err(&req.owner, false);
            self.apply(fx, cx);
            return;
        }
        let owner = req.owner;
        // Stored on `self.stat_request` (never detached) so hide/disconnect/chat switch cancels it.
        self.stat_request = Some(cx.spawn(async move |this, cx| {
            let outcome = reply_rx.await;
            let _ = this.update(cx, |this, cx| {
                this.stat_request = None;
                let fx = match outcome {
                    Ok(Ok(stat)) => this.state.on_stat_ok(&owner, stat.stamp),
                    Ok(Err(err)) => this.state.on_stat_err(&owner, err.unsupported_route),
                    Err(_) => this.state.on_stat_err(&owner, false),
                };
                this.apply(fx, cx);
            });
        }));
    }

    fn handle_webview_event(&mut self, event: WebViewEvent, cx: &mut Context<Self>) {
        let key = event.owner.chat_key();
        let view_matches = self
            .webviews
            .get(&(key, event.owner.tab_id))
            .is_some_and(|live| live.view.view_id() == event.view_id);
        let fx = self.state.on_webview_event(&event.owner, view_matches, event.kind);
        self.apply(fx, cx);
    }

    fn ensure_active_webview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_handle = Some(window.window_handle());
        let Some(ctx) = self.state.ctx.clone().filter(PreviewContext::is_live) else { return };
        let Some(tab) = self.state.current_selected_tab().cloned() else { return };
        if tab.crashed || !tab.uses_webview() {
            return;
        }
        if tab.needs_baseline() {
            self.prepare_selected_and_watch(false, cx);
            return;
        }
        if tab.needs_forward().is_some() {
            self.dispatch_forward_if_needed(cx);
            return;
        }
        if tab.error.is_some() {
            return;
        }
        let key = ctx.key();
        let wkey = (key.clone(), tab.id);
        let desired_key = match &tab.kind {
            PreviewTabKind::File { root, token, .. } => WebViewBindingKey::File {
                gateway: ctx.gateway.id.clone(),
                profile: ctx.profile.clone(),
                session: ctx.session.clone(),
                token: token.clone(),
                confine_root: root.confine_root().to_owned(),
                exact_file: root.exact_file().map(str::to_owned),
            },
            PreviewTabKind::Web { .. } => {
                let Some(origin) = tab.origin() else { return };
                WebViewBindingKey::Web { origin }
            }
            PreviewTabKind::Message { .. } => return,
        };
        if let Some(live) = self.webviews.get_mut(&wkey) && live.binding_key == desired_key {
            live.view.set_background(theme::surface(), cx);
            if live.generation != tab.generation && let Some(url) = tab.webview_load_url() {
                live.generation = tab.generation;
                live.view.reload_url(tab.generation, &url);
            }
            return;
        }

        self.teardown_tab_webview(&key, tab.id);
        let owner = PreviewOwner {
            gateway: ctx.gateway.id,
            profile: ctx.profile,
            session: ctx.session,
            tab_id: tab.id,
            generation: tab.generation,
        };
        let (Some(origin), Some(entry_url)) = (tab.origin(), tab.webview_load_url()) else {
            if let Some(t) = self.state.tabs.get_mut(&key).and_then(|tabs| tabs.by_id_mut(tab.id)) {
                t.error = Some("This file path cannot be opened in Preview.".into());
            }
            return;
        };
        let built = match &tab.kind {
            PreviewTabKind::File { path, root, token, .. } => {
                let binding = FileSchemeBinding {
                    owner,
                    token: token.clone(),
                    entry_host_path: path.clone(),
                    root: root.clone(),
                    requests: self.requests.clone(),
                    events: self.webview_events_tx.clone(),
                    semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_SCHEME_READS)),
                    budget: Arc::new(LoadBudget::new(MAX_LOAD_TOTAL_BYTES)),
                };
                PreviewWebView::new_file(binding, origin, &entry_url, window, cx)
            }
            PreviewTabKind::Web { .. } => {
                PreviewWebView::new_web(owner, origin, &entry_url, self.webview_events_tx.clone(), window, cx)
            }
            PreviewTabKind::Message { .. } => return,
        };
        match built {
            Ok(view) => {
                self.webviews.insert(wkey, LiveWebView { generation: tab.generation, binding_key: desired_key, view });
            }
            Err(error) => {
                if let Some(t) = self.state.tabs.get_mut(&key).and_then(|tabs| tabs.by_id_mut(tab.id)) {
                    t.error = Some(error);
                }
            }
        }
    }
    fn ensure_source_view(&mut self, cx: &mut Context<Self>) {
        let Some(ctx) = self.state.ctx.as_ref() else { self.source_view = None; return; };
        let Some(tab) = self.state.current_selected_tab() else { self.source_view = None; return; };
        if !tab.shows_source() { return; }
        let PreviewTabKind::File { path, .. } = &tab.kind else { return; };
        let Some(src) = tab.source_data.as_ref().filter(|s| !s.binary) else { self.source_view = None; return; };
        let desired = (ctx.key(), tab.id, tab.generation);
        if self.source_view.as_ref().is_some_and(|(k, _)| *k == desired) { return; }
        let (path, text, lang, truncated) = (path.clone(), src.text.clone(), Some(src.language.clone()), src.truncated);
        self.source_view = Some((desired, cx.new(|cx| CodeView::new_file(path, text, lang, truncated, false, false, cx))));
    }
}

impl Render for PreviewPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ctx) = self.state.ctx.clone() else {
            return placeholder("Open a chat to use Preview.");
        };
        self.ensure_active_webview(window, cx);
        self.ensure_source_view(cx);
        let key = ctx.key();
        let tabs_snapshot: Vec<_> = self
            .state
            .tabs
            .get(&key)
            .map(|tabs| {
                let sel = tabs.selected_id();
                tabs.tabs().iter().map(|t| (t.id, t.label.clone(), Some(t.id) == sel)).collect()
            })
            .unwrap_or_default();
        let selected = self.state.current_selected_tab().cloned();
        let can_back = selected.as_ref().is_some_and(PreviewTab::can_go_back);
        let can_forward = selected.as_ref().is_some_and(PreviewTab::can_go_forward);
        let copy_value = selected.as_ref().map(|t| t.display_address().to_owned());
        let can_toggle_source = selected.as_ref().is_some_and(PreviewTab::can_toggle_source);
        let showing_source = selected.as_ref().is_some_and(PreviewTab::shows_source);

        let tab_strip = (!tabs_snapshot.is_empty()).then(|| {
            div().flex_none().flex().flex_wrap().items_center().gap_1().children(
                tabs_snapshot.into_iter().map(|(id, label, active)| {
                    div()
                        .id(("preview-tab", id))
                        .px_2().py(px(3.)).rounded_md().border_1()
                        .border_color(if active { theme::accent() } else { theme::border() })
                        .bg(if active { theme::selected() } else { theme::surface() })
                        .flex().items_center().gap_1().max_w(px(180.)).text_xs().cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let fx = this.state.select_tab(id);
                            this.apply(fx, cx);
                        }))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .id(("preview-tab-close", id))
                                .px(px(2.)).rounded_sm().text_color(theme::muted())
                                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                                .child("×")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let fx = this.state.close_tab(id);
                                    this.apply(fx, cx);
                                })),
                        )
                }),
            )
        });

        let browser_bar = div()
            .flex_none().flex().items_center().gap_1()
            .child(nav_btn("preview-back", "‹", "Back", can_back).when(can_back, |b| {
                b.on_click(cx.listener(|this, _, _, _| this.step_history(true)))
            }))
            .child(nav_btn("preview-forward", "›", "Forward", can_forward).when(can_forward, |b| {
                b.on_click(cx.listener(|this, _, _, _| this.step_history(false)))
            }))
            .child(
                theme::icon_button("preview-reload", "refresh-cw", "Reload", false, selected.is_some())
                    .when(selected.is_some(), |b| b.on_click(cx.listener(|this, _, _, cx| this.reload_selected(cx)))),
            )
            .child(
                div()
                    .flex_1().min_w_0().px_2().py(px(3.)).rounded(px(6.))
                    .border_1().border_color(theme::border()).bg(theme::surface()).text_xs()
                    .child(self.preview_url.clone()),
            )
            .child(
                theme::icon_button("preview-copy", "copy", "Copy address", false, copy_value.is_some()).when_some(
                    copy_value,
                    |b, value| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                            this.state.notice = "Address copied.".into();
                            cx.notify();
                        }))
                    },
                ),
            )
            .child(
                theme::icon_button("preview-close-pane", "x", "Close Preview", false, true)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewPaneEvent::ClosePane))),
            );

        let markdown_file = selected.as_ref().is_some_and(PreviewTab::is_markdown);
        let mode_bar = can_toggle_source.then(|| {
            div()
                .flex_none().flex().items_center().gap_1()
                .child(pill_btn("preview-mode-render", if markdown_file { "Formatted" } else { "Preview" }, !showing_source).on_click(
                    cx.listener(|this, _, _, cx| {
                        let fx = this.state.toggle_mode(PreviewMode::Preview);
                        this.apply(fx, cx);
                    }),
                ))
                .child(pill_btn("preview-mode-source", if markdown_file { "Raw" } else { "Source" }, showing_source).on_click(
                    cx.listener(|this, _, _, cx| {
                        let fx = this.state.toggle_mode(PreviewMode::Source);
                        this.apply(fx, cx);
                    }),
                ))
        });

        let status_banner = if !self.state.notice.is_empty() {
            Some(self.state.notice.clone())
        } else if selected.as_ref().is_some_and(|t| t.loading) {
            Some("Loading…".into())
        } else {
            None
        };

        let reload_action = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            pill_btn(id, label, true)
                .on_click(cx.listener(|this, _, _, cx| this.reload_selected(cx)))
                .into_any_element()
        };

        let content: AnyElement = match selected {
            None => card()
                .p_4().flex().flex_col().items_center().justify_center().gap_2()
                .text_sm().text_color(theme::muted())
                .child(theme::icon("globe", 22., theme::muted()))
                .child("Enter an https:// URL above, or open an HTML, SVG, PDF, or image file from chat.")
                .into_any_element(),
            Some(tab) if tab.crashed => message_card(
                "Preview stopped",
                "The web content process ended unexpectedly.",
                Some(reload_action("preview-crash-reload", "Reload", cx)),
            ),
            Some(tab) => match &tab.kind {
                PreviewTabKind::Message { title, body, action, .. } => {
                    let btn = action.as_ref().map(|act| match act {
                        MessageAction::OpenInBrowser(url) => {
                            let url = url.clone();
                            pill_btn("preview-open-external", "Open in Browser", true)
                                .text_color(theme::accent())
                                .on_click(cx.listener(move |_, _, window, cx| {
                                    crate::links::open(&url, window, cx);
                                }))
                                .into_any_element()
                        }
                        MessageAction::CopyUrl(url) => {
                            let url = url.clone();
                            pill_btn("preview-copy-unreachable", "Copy URL", true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                                    this.state.notice = "Address copied.".into();
                                    cx.notify();
                                }))
                                .into_any_element()
                        }
                    });
                    message_card(title, body, btn)
                }
                PreviewTabKind::File { token, .. } if tab.shows_source() || tab.is_markdown() => {
                    if let Some(err) = &tab.source_error {
                        message_card("Could not load source", err, Some(reload_action("preview-source-retry", "Retry", cx)))
                    } else if tab.source_data.as_ref().is_some_and(|src| src.binary) {
                        message_card("Binary file", "Source view is unavailable for binary files.", None)
                    } else if let Some(src) = tab.source_data.as_ref().filter(|_| tab.is_markdown() && !tab.shows_source()) {
                        let scope: SharedString = format!("markdown-preview-{token}").into();
                        let (_, _, blocks) = self.markdown_cache.get_or_insert_with(|| {
                            (token.clone(), tab.generation, markdown::parse(&src.text))
                        });
                        div().id("preview-markdown").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap_2().p_3().children(
                            blocks.iter().enumerate().map(|(i, block)| {
                                markdown::render(block, crate::select::At { scope: scope.clone(), block: (0, i) })
                            }),
                        ).into_any_element()
                    } else if let Some(view) = self.active_code_view() {
                        view.into_any_element()
                    } else {
                        placeholder(if ctx.gateway.paused {
                            "Gateway is paused."
                        } else if ctx.is_live() {
                            "Loading source…"
                        } else {
                            "Disconnected from gateway."
                        })
                    }
                }
                PreviewTabKind::File { .. } | PreviewTabKind::Web { .. } => {
                    if ctx.gateway.paused {
                        message_card("Gateway paused", "Resume the gateway to load Preview.", None)
                    } else if !ctx.is_live() {
                        message_card("Gateway disconnected", "Preview will reload automatically once the gateway reconnects.", None)
                    } else if let Some(err) = &tab.error {
                        message_card("Preview could not load", err, Some(reload_action("preview-error-retry", "Reload", cx)))
                    } else if let Some(live) = self.webviews.get(&(key, tab.id)) {
                        div()
                            .flex_1().min_h_0().w_full()
                            .border_1().border_color(theme::border()).bg(theme::surface())
                            .child(live.view.native_view())
                            .into_any_element()
                    } else {
                        placeholder("Loading preview…")
                    }
                }
            },
        };

        div()
            .flex_1().min_h_0().flex().flex_col().gap_2()
            .children(tab_strip)
            .child(browser_bar)
            .children(mode_bar)
            .when_some(status_banner, |col, msg| col.child(div().flex_none().text_xs().text_color(theme::muted()).child(msg)))
            .child(content)
            .into_any_element()
    }
}

fn new_preview_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn card() -> gpui::Div {
    div().flex_1().min_h_0().rounded_md().border_1().border_color(theme::border()).bg(theme::surface())
}

fn nav_btn(id: &'static str, symbol: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id).role(gpui::Role::Button).aria_label(label)
        .size(px(26.)).flex_none().rounded(px(6.))
        .flex().items_center().justify_center().text_sm()
        .text_color(if enabled { theme::text() } else { theme::faint() })
        .when(enabled, |b| b.cursor_pointer().hover(|b| b.bg(theme::hover())).active(|b| b.bg(theme::selected())))
        .tooltip(theme::tooltip(label))
        .child(symbol)
}

fn pill_btn(id: &'static str, label: &'static str, active: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id).role(gpui::Role::Button).aria_label(label).rounded_md().px_2().py_1().text_xs().cursor_pointer()
        .hover(|b| b.bg(theme::hover()))
        .when(active, |b| b.bg(theme::selected()).font_weight(FontWeight::MEDIUM))
        .child(SharedString::from(label))
}

fn placeholder(text: &'static str) -> AnyElement {
    card().flex().items_center().justify_center().p_4().text_sm().text_color(theme::muted()).child(text).into_any_element()
}

fn message_card(title: &str, body: &str, action: Option<AnyElement>) -> AnyElement {
    card()
        .p_4().flex().flex_col().items_start().gap_2()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title.to_owned()))
        .child(div().text_sm().text_color(theme::muted()).child(body.to_owned()))
        .children(action)
        .into_any_element()
}
