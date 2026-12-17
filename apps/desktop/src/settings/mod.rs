pub mod backend;
mod config;
mod device;
pub mod gateways;
mod mono;
mod panels;
mod status;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(not(all(target_os = "macos", not(test))))]
use gpui::ClipboardEntry;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, FontWeight, MouseButton, PathPromptOptions, Render, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use hermes_core::{
    GatewayConfig, P2pInvitePreview, P2pPairingInput, P2pRedeemOutcome, P2pRedeemStage,
    models::{CREDENTIAL_PASSWORD, CREDENTIAL_SESSION_TOKEN, CREDENTIAL_TICKET},
    p2p_key_fingerprint,
};
use tokio::sync::mpsc::UnboundedSender;
use zeroize::Zeroizing;

use crate::{
    address,
    composer::Composer,
    gateway::{AuthOutcome, AuthWork, P2pUpdate, Request},
    gateway_auth,
    p2p::{
        camera_state::{CAMERA_PERMISSION_DENIED_HINT, CameraEvent},
        pair_link_queue::{
            ActiveImageDecode, ActiveInviteKey, FormOccupancy, ImageDecodeGuard, IncomingPairLink,
            InviteEditDecision, P2pPasteTarget, PairingSource, RouteDecision,
            decide_invite_field_edit, decide_p2p_paste_target, decide_route,
            should_focus_p2p_form,
        },
        pairing::{self, Probe},
        qr_image::{
            BoundedPasteboardText, ClipboardImagePick, MAX_CLIPBOARD_TEXT_BYTES,
            P2pPasteboardPayload, QrDecodeResult, QrImageError,
        },
    },
    secure, theme,
};
#[cfg(not(all(target_os = "macos", not(test))))]
use crate::p2p::qr_image::{
    ClipboardImageBytes, ClipboardImageKind, MAX_IMAGE_BYTES, select_clipboard_image,
};
use backend::{Data, Page, Target, Work};
use gateways::Mode;

use crate::{
    settings_device::{NotificationPermission, NotificationPrefs, StoragePart},
    settings_status::{StatusPage, StatusRead, StatusScope, StatusTicket},
};

const USER_INFO: &str = "Leave the user name and password out of the address.";
const CLIPBOARD_TEXT_TOO_LARGE_ERROR: &str = "Pairing input exceeds the maximum length (16 KiB).";

pub enum Event {
    Connect(String),
    Close,
    HideNousModels(bool),
    /// Settings ▸ Notifications' switches changed: the window applies and remembers them.
    Notifications(NotificationPrefs),
    /// Settings ▸ Bot relay was turned on or off: the window remembers it.
    BotRelay(bool),
}

/// What Settings' pages kept on this Mac start from (`desktop-state.json`, the store's folder).
pub struct DeviceSettings {
    pub hide_nous_models: bool,
    pub notifications: NotificationPrefs,
    pub bot_relay: bool,
    /// The chat cache Storage measures and clears (`Store::cache_dir`).
    pub cache_dir: PathBuf,
}

pub enum RegistryWork {
    Save(Box<gateways::Draft>),
    Remove(String),
    MakeDefault(String),
}

pub(super) enum ConfirmAction {
    RemoveGateway {
        id: String,
        unpair: Option<String>,
        copy: bool,
    },
    Config(crate::settings_config::Confirmation),
    DeleteKey(String),
}

struct ConfirmPrompt {
    title: String,
    detail: String,
    cancel_focus: FocusHandle,
    action_focuses: Vec<FocusHandle>,
    previous_focus: Option<FocusHandle>,
    actions: Vec<(&'static str, ConfirmAction)>,
    attempt: u64,
    target: Option<Target>,
}

pub struct Settings {
    requests: UnboundedSender<Request>,
    gateways: Vec<GatewayConfig>,
    /// True once the initial saved gateway list has arrived from the gateway worker (prevents a
    /// cold-launch race from hiding "Make active gateway" and forcing it ON, Claude 7).
    gateways_loaded: bool,
    shown_gateway: Option<String>,
    connected_gateway: Option<String>,
    profiles: Vec<String>,
    profile: String,
    page: Page,
    hide_nous_models: bool,
    data: Option<Data>,
    /// Configuration's draft and its open section (`config.rs`).
    config: Option<config::ConfigPage>,
    filter: Entity<Composer>,
    _filter_observer: Subscription,
    gateway_form: Option<GatewayForm>,
    editor: Option<Editor>,
    confirm_prompt: Option<ConfirmPrompt>,
    /// Valid external pairing link held non-destructively when Settings had unfinished work
    /// (confirmation modal, open sub-editor, unsaved config, or in-flight request, Claude 2).
    deferred_pair_link: Option<P2pPairingInput>,
    /// Restores keyboard focus on the next render when `confirm_prompt` is cleared without a
    /// `Window` (e.g. when the connected gateway changes while the modal is open).
    pending_focus_restore: Option<FocusHandle>,
    /// Focuses `gateway_form.p2p_focus` on the next render so `⌘V` works on the P2P add-gateway
    /// form even when no text field is focused (Claude 3 / Agy 3).
    pending_p2p_focus: bool,
    /// Monotonic form-ID and image-decode request counter across recreated forms (Codex 5).
    image_guard: ImageDecodeGuard,
    attempt: u64,
    in_flight: bool,
    status: String,
    error: bool,
    /// What the last test of each P2P gateway found.
    probes: HashMap<String, Probe>,
    /// The pairing under way: its number and how far it got.
    pairing: Option<(u64, Option<P2pRedeemStage>)>,
    pairings: u64,
    /// Password sign-in (`true`) or sign-out (`false`) under way, independent of gateway switches.
    auth_work: Option<(u64, bool)>,
    auth_seq: u64,
    /// Active gateway-form `secure::read` prompt sequence (`None` when none is open).
    secret_prompt_open: Option<u64>,
    secret_prompt_seq: u64,
    /// The command that revokes a P2P gateway being removed on its server, and whether it was
    /// copied: said once the removal is done.
    unpair: Option<(String, bool)>,
    notification_prefs: NotificationPrefs,
    /// What macOS lets the app do, as last read.
    permission: Option<NotificationPermission>,
    bot_relay: bool,
    relay_status: Option<hermes_core::BotRelayStatus>,
    /// Asks for the relay's status while its page shows it running.
    relay_poll: Option<gpui::Task<()>>,
    cache_dir: PathBuf,
    storage_cache: StoragePart,
    storage_media: StoragePart,
    /// Status & usage: its tabs' reads for the current gateway profile.
    status_page: StatusPage,
    /// The Status & usage read under way.
    status_ticket: Option<StatusTicket>,
    /// Status & usage ▸ Logs' search words.
    log_search: Entity<Composer>,
}

impl EventEmitter<Event> for Settings {}

impl Settings {
    pub fn new(
        requests: UnboundedSender<Request>,
        device: DeviceSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = field("Filter items", "", cx);
        let observer = cx.observe(&filter, |this, _, cx| {
            this.config_filter_changed(cx);
            cx.notify()
        });
        Self {
            requests,
            gateways: Vec::new(),
            gateways_loaded: false,
            shown_gateway: None,
            connected_gateway: None,
            profiles: vec!["default".into()],
            profile: "default".into(),
            page: Page::Gateways,
            hide_nous_models: device.hide_nous_models,
            data: None,
            config: None,
            filter,
            _filter_observer: observer,
            gateway_form: None,
            editor: None,
            confirm_prompt: None,
            deferred_pair_link: None,
            pending_focus_restore: None,
            pending_p2p_focus: false,
            image_guard: ImageDecodeGuard::new(),
            attempt: 0,
            in_flight: false,
            status: String::new(),
            error: false,
            probes: HashMap::new(),
            pairing: None,
            pairings: 0,
            auth_work: None,
            auth_seq: 0,
            secret_prompt_open: None,
            secret_prompt_seq: 0,
            unpair: None,
            notification_prefs: device.notifications,
            permission: None,
            bot_relay: device.bot_relay,
            relay_status: None,
            relay_poll: None,
            cache_dir: device.cache_dir,
            storage_cache: StoragePart::default(),
            storage_media: StoragePart::default(),
            status_page: StatusPage::default(),
            status_ticket: None,
            log_search: field("Filter text…", "", cx),
        }
    }

    fn new_gateway_form(
        &mut self,
        config: Option<&GatewayConfig>,
        cx: &mut Context<Self>,
    ) -> GatewayForm {
        let form_id = self.image_guard.next_form_id();
        let default_operator = pairing::default_operator_name(&self.gateways);
        GatewayForm::new(form_id, config, &default_operator, cx)
    }

    fn is_paused(&self, id: &str) -> bool { self.gateways.iter().any(|g| g.id == id && g.paused) }

    fn set_gateway_paused(&mut self, id: String, paused: bool, cx: &mut Context<Self>) {
        self.probes.remove(&id);
        let foreground = !paused && self.shown_gateway.as_ref() == Some(&id);
        if self.requests.send(Request::SetPaused { id, paused, foreground }).is_err() {
            self.pause_failed("The gateway worker stopped.".into(), cx);
            return;
        }
        cx.notify();
    }

    pub fn pause_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.status = error;
        self.error = true;
        cx.notify();
    }

    pub fn sync(
        &mut self,
        gateways: Vec<GatewayConfig>,
        gateways_loaded: bool,
        shown: Option<String>,
        connected: Option<String>,
        mut profiles: Vec<String>,
        preferred: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.gateways = gateways;
        self.shown_gateway = shown;
        if gateways_loaded {
            self.gateways_loaded = true;
        }
        // Keep any open P2P gateway editor in sync when `p2p_pending` clears on connect, and
        // refresh the default `make_active` flag once the saved gateway list finishes loading
        // after a cold-launch external pairing link arrived (D3 / Claude 7).
        if let Some(form) = &mut self.gateway_form {
            if let Some(saved) = &mut form.saved
                && let Some(updated) = self.gateways.iter().find(|g| g.id == saved.id)
            {
                saved.p2p_pending = updated.p2p_pending;
                saved.p2p_label = updated.p2p_label.clone();
                saved.p2p_device_public_key = updated.p2p_device_public_key.clone();
                saved.paused = updated.paused;
                saved.has_auth_token = updated.has_auth_token;
                saved.token_unreadable_reason = updated.token_unreadable_reason.clone();
                saved.auth_username = updated.auth_username.clone();
                form.has_token = updated.has_auth_token;
            } else if form.saved.is_none() && self.gateways_loaded {
                if !form.make_active_touched {
                    form.make_active =
                        pairing::default_make_active(form.source, !self.gateways.is_empty());
                }
                if !form.operator_edited && form.operator.read(cx).content.trim().is_empty() {
                    let default_op = pairing::default_operator_name(&self.gateways);
                    if !default_op.is_empty() {
                        form.set_operator_silently(default_op, cx);
                    }
                }
            }
        }
        let gateways = &self.gateways;
        self.probes.retain(|id, _| !gateways.iter().any(|g| g.id == *id && g.paused));
        if profiles.is_empty() {
            profiles.push("default".into());
        }
        let target_changed = self.connected_gateway != connected;
        self.connected_gateway = connected;
        if !profiles.contains(&self.profile) || target_changed {
            self.profile = preferred
                .filter(|profile| profiles.contains(profile))
                .unwrap_or_else(|| profiles[0].clone());
        }
        self.profiles = profiles;
        if target_changed {
            // A response for the previous gateway cannot populate this view after a switch.
            self.attempt = self.attempt.wrapping_add(1);
            self.in_flight = false;
            self.drop_confirm_without_window();
            self.reset_page();
            if self.page.on_gateway() && self.connected_gateway.is_some() {
                self.load_page(cx);
            }
        }
        cx.notify();
    }

    /// Dismisses an open confirmation, sub-form or editor on Escape; returns `false` when Settings
    /// itself should close. Consumes Escape without clearing the gateway form while a P2P pairing
    /// is in flight so a `Pending` result cannot be dropped.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.close_confirm(window, cx) {
            return true;
        }
        if self.pairing.is_some() || self.auth_work.is_some() || self.secret_prompt_open.is_some() {
            return true;
        }
        if self.stop_camera() {
            self.pending_p2p_focus = true;
            cx.notify();
            return true;
        }
        if self.editor.take().is_some() || self.gateway_form.take().is_some() {
            self.invalidate_secret_prompt();
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Cycles keyboard focus inside an open confirmation modal so Tab / Shift-Tab cannot escape to
    /// background controls. Returns `true` when a modal is open and handled the step.
    pub fn step_confirm_focus(&self, forward: bool, window: &mut Window, cx: &mut App) -> bool {
        let Some(prompt) = self.confirm_prompt.as_ref() else {
            return false;
        };
        let total = 1 + prompt.action_focuses.len();
        let handle_at = |idx: usize| -> &FocusHandle {
            if idx == 0 {
                &prompt.cancel_focus
            } else {
                &prompt.action_focuses[idx - 1]
            }
        };
        let current = (0..total).find(|&i| handle_at(i).is_focused(window));
        let next = match current {
            Some(i) if forward => (i + 1) % total,
            Some(i) => (i + total - 1) % total,
            None if forward => 0,
            None => total - 1,
        };
        window.focus(handle_at(next), cx);
        true
    }

    pub fn has_confirm_prompt(&self) -> bool {
        self.confirm_prompt.is_some()
    }

    fn invalidate_secret_prompt(&mut self) {
        self.secret_prompt_seq = self.secret_prompt_seq.wrapping_add(1);
        self.secret_prompt_open = None;
        if let Some(form) = &mut self.gateway_form {
            form.password = None;
        }
    }

    /// Clears an open confirmation modal and any deferred focus restore when hiding Settings
    /// without a `Window` reference (so reopening Settings later never steals focus to an old
    /// button).
    pub fn clear_confirm(&mut self, cx: &mut Context<Self>) {
        let camera_stopped = self.stop_camera();
        let had_prompt = self.secret_prompt_open.is_some()
            || self.gateway_form.as_ref().is_some_and(|f| f.password.is_some());
        self.invalidate_secret_prompt();
        let image_cancelled = self.gateway_form.as_mut().is_some_and(|form| {
            form.cancel_active_image_decode()
        });
        let changed = self.confirm_prompt.take().is_some() || camera_stopped || image_cancelled || had_prompt;
        self.pending_focus_restore = None;
        self.pending_p2p_focus = false;
        if changed {
            cx.notify();
        }
    }

    fn drop_confirm_without_window(&mut self) {
        if let Some(prompt) = self.confirm_prompt.take()
            && let Some(previous) = prompt.previous_focus
        {
            self.pending_focus_restore = Some(previous);
        }
    }

    pub(super) fn interactive(&self) -> bool {
        !self.in_flight && self.auth_work.is_none() && self.secret_prompt_open.is_none() && self.confirm_prompt.is_none()
    }

    fn has_visible_p2p_add_form(&self) -> bool {
        let has_new_p2p_form = self
            .gateway_form
            .as_ref()
            .is_some_and(|f| f.saved.is_none() && f.mode == Mode::P2p);
        let has_pending_result = self
            .gateway_form
            .as_ref()
            .is_some_and(|f| f.pending.is_some());
        should_focus_p2p_form(
            self.page == Page::Gateways,
            self.confirm_prompt.is_some(),
            has_new_p2p_form,
            has_pending_result,
        )
    }

    /// Settings came to the front: clear any stale deferred focus restore, restore `⌘V` focus on
    /// a retained P2P add-gateway form (Codex 4), and test P2P gateways.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.pending_focus_restore = None;
        let restore_p2p = self.has_visible_p2p_add_form();
        if restore_p2p {
            self.pending_p2p_focus = true;
        }
        if self.page == Page::Gateways {
            self.probe_all(cx);
        }
        if !self.page.on_gateway() {
            self.device_page_opened(cx);
        }
        if restore_p2p {
            cx.notify();
        }
    }

    fn reset_page(&mut self) {
        self.data = None;
        self.config = None;
        self.editor = None;
        self.drop_confirm_without_window();
        self.status.clear();
        self.error = false;
        // Status & usage reads the gateway profile now chosen; anything read or asked for another
        // is dropped.
        self.status_ticket = None;
        self.status_page.set_scope(self.target().map(|target| StatusScope {
            gateway: target.gateway,
            profile: target.profile,
        }));
    }

    fn select(&mut self, page: Page, cx: &mut Context<Self>) {
        if !self.interactive() || self.page == page {
            return;
        }
        if page != Page::Gateways {
            self.stop_camera();
            self.invalidate_secret_prompt();
            if let Some(form) = &mut self.gateway_form {
                form.cancel_active_image_decode();
            }
            self.pending_p2p_focus = false;
        }
        self.page = page;
        self.filter
            .update(cx, |field, cx| field.restore_draft(String::new(), cx));
        self.reset_page();
        if page.on_gateway() && self.connected_gateway.is_some() {
            self.load_page(cx);
        }
        if !page.on_gateway() {
            self.device_page_opened(cx);
        }
        if page == Page::Gateways {
            if self.has_visible_p2p_add_form() {
                self.pending_p2p_focus = true;
            }
            self.probe_all(cx);
        }
        cx.notify();
    }

    fn target(&self) -> Option<Target> {
        Some(Target {
            gateway: self.connected_gateway.clone()?,
            profile: self.profile.clone(),
        })
    }

    /// Reads the shown gateway page again: Status & usage its shown tab, the others their data.
    fn load_page(&mut self, cx: &mut Context<Self>) {
        if self.page == Page::Status {
            let read = self.status_page.read_for(self.status_page.tab);
            self.read_status(read, cx);
        } else {
            self.perform(Work::Load, cx);
        }
    }

    /// Asks for one of Status & usage's tabs. Its answer must match both this request (`attempt`)
    /// and the gateway profile the page still reads (`status_ticket`).
    fn read_status(&mut self, read: StatusRead, cx: &mut Context<Self>) {
        if self.in_flight {
            return;
        }
        let Some(target) = self.target() else {
            self.status = "Connect a gateway to edit these settings.".into();
            self.error = true;
            cx.notify();
            return;
        };
        // The profile can change under the page without a reset (a gateway's list of profiles
        // changed): the page then reads the one now chosen.
        let scope = StatusScope {
            gateway: target.gateway.clone(),
            profile: target.profile.clone(),
        };
        if self.status_page.scope.as_ref() != Some(&scope) {
            self.status_page.set_scope(Some(scope));
        }
        let Some(ticket) = self.status_page.begin(read.clone()) else {
            return;
        };
        self.status_ticket = Some(ticket);
        let id = self.attempt.wrapping_add(1);
        self.begin(
            id,
            Request::Settings {
                id,
                target,
                page: Page::Status,
                work: Work::Status(read),
            },
            cx,
        );
        if !self.in_flight
            && let Some(ticket) = self.status_ticket.take()
        {
            self.status_page.finish(ticket, Err(self.status.clone()));
        }
    }

    fn perform(&mut self, work: Work, cx: &mut Context<Self>) {
        if self.in_flight {
            return;
        }
        let Some(target) = self.target() else {
            self.status = "Connect a gateway to edit these settings.".into();
            self.error = true;
            cx.notify();
            return;
        };
        let id = self.attempt.wrapping_add(1);
        self.begin(
            id,
            Request::Settings {
                id,
                target,
                page: self.page,
                work,
            },
            cx,
        );
    }

    fn registry(&mut self, work: RegistryWork, cx: &mut Context<Self>) {
        if !self.in_flight {
            if !matches!(work, RegistryWork::Remove(_)) {
                self.unpair = None;
            }
            let id = self.attempt.wrapping_add(1);
            self.begin(id, Request::Registry { id, work }, cx);
        }
    }

    fn begin(&mut self, id: u64, request: Request, cx: &mut Context<Self>) {
        match self.requests.send(request) {
            Ok(()) => {
                self.in_flight = true;
                self.attempt = id;
                self.status.clear();
                self.error = false;
            }
            Err(_) => {
                self.status = "The gateway worker stopped.".into();
                self.error = true;
            }
        }
        cx.notify();
    }

    pub fn received(&mut self, id: u64, result: Result<Data, String>, cx: &mut Context<Self>) {
        if self.attempt != id {
            return;
        }
        self.in_flight = false;
        if let Some(ticket) = self.status_ticket.take() {
            let answer = match result {
                Ok(Data::Status(data)) => Ok(data),
                Ok(_) => Err("The gateway sent something else.".into()),
                Err(error) => Err(error),
            };
            self.status_page.finish(ticket, answer);
            cx.notify();
            return;
        }
        match result {
            Ok(Data::Saved { data, note }) => {
                self.editor = None;
                if let Some(data) = data {
                    self.set_data(*data, true, cx);
                } else {
                    self.data = None;
                    self.config = None;
                }
                self.status = note;
                self.error = false;
            }
            Ok(data) => self.set_data(data, false, cx),
            Err(error) => {
                self.status = error;
                self.error = true;
            }
        }
        cx.notify();
    }

    pub fn registry_received(
        &mut self,
        id: u64,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.attempt != id {
            return;
        }
        self.in_flight = false;
        let unpair = self.unpair.take();
        let outcome = crate::chat_submit::finish_gateway_remove(result, unpair);
        if outcome.clear_form {
            self.gateway_form = None;
        }
        if let Some(command) = outcome.clipboard_command {
            cx.write_to_clipboard(ClipboardItem::new_string(command));
        }
        self.status = outcome.status;
        self.error = outcome.error;
        cx.notify();
    }

    /// Pairing and probing P2P gateways.
    pub fn p2p_received(&mut self, update: P2pUpdate, cx: &mut Context<Self>) {
        match update {
            P2pUpdate::Stage { id, stage } => {
                if let Some((pairing, at)) = &mut self.pairing
                    && *pairing == id
                {
                    *at = Some(stage);
                }
            }
            P2pUpdate::Paired {
                id,
                make_active,
                result,
            } => {
                if self.pairing.is_none_or(|(pairing, _)| pairing != id) {
                    return;
                }
                self.pairing = None;
                match result {
                    Ok(P2pRedeemOutcome::Paired { gateway }) => {
                        self.gateway_form = None;
                        self.pending_focus_restore = None;
                        self.error = false;
                        if make_active {
                            self.status = format!("Paired with “{}”.", gateway.name);
                            cx.emit(Event::Connect(gateway.id));
                        } else {
                            self.status = format!(
                                "Paired with “{}”. Select Connect to switch to it.",
                                gateway.name
                            );
                        }
                    }
                    Ok(P2pRedeemOutcome::Pending { gateway, message }) => {
                        if let Some(form) = &mut self.gateway_form {
                            // Drop the redeemed bearer secret immediately (Agy 4) and clear
                            // invite state so subsequent links or Replace never stay stuck on
                            // the Pending screen.
                            form.cancel_active_image_decode();
                            form.reset_invite_state(cx);
                            form.pending = Some(Pending {
                                id: gateway.id,
                                name: gateway.name,
                                message,
                            });
                        }
                        self.status.clear();
                        self.error = false;
                    }
                    Err(error) => {
                        self.status = error;
                        self.error = true;
                    }
                }
            }
            P2pUpdate::Probed { gateway, result } => {
                if self.is_paused(&gateway) {
                    self.probes.remove(&gateway);
                } else {
                    let probe = match result {
                        Ok(ms) => Probe::Reachable(ms),
                        Err(error) => Probe::Failed(error),
                    };
                    self.probes.insert(gateway, probe);
                }
            }
            P2pUpdate::Diagnostics { report } => {
                cx.write_to_clipboard(ClipboardItem::new_string(report));
                self.status = "Copied P2P diagnostics.".into();
                self.error = false;
            }
            P2pUpdate::DebugLog { report } => {
                self.save_p2p_debug_log(report, cx);
            }
        }
        cx.notify();
    }

    fn save_p2p_debug_log(&mut self, report: String, cx: &mut Context<Self>) {
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let directory = if directory.join("Downloads").is_dir() {
            directory.join("Downloads")
        } else {
            directory
        };
        let selection = cx.prompt_for_new_path(&directory, Some("hermes-p2p-debug-log.txt"));
        cx.spawn(async move |this, cx| {
            let Ok(result) = selection.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(destination)) => match std::fs::write(&destination, report.as_bytes()) {
                        Ok(()) => {
                            this.status = "Saved P2P debug log.".into();
                            this.error = false;
                        }
                        Err(err) => {
                            this.status = format!("Could not save P2P debug log: {err}");
                            this.error = true;
                        }
                    },
                    Ok(None) => {
                        this.status.clear();
                        this.error = false;
                    }
                    Err(_) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(report));
                        this.status = "Copied P2P debug log to clipboard.".into();
                        this.error = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn probe_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .gateways
            .iter()
            .filter(|gateway| gateway.is_p2p() && !gateway.paused)
            .map(|gateway| gateway.id.clone())
            .collect();
        for id in ids {
            self.probe(id, cx);
        }
    }

    /// Times a P2P gateway's answer through the worklet, apart from the app's own socket.
    fn probe(&mut self, id: String, cx: &mut Context<Self>) {
        if self.is_paused(&id) || self.probes.get(&id) == Some(&Probe::Testing) {
            return;
        }
        if self.requests.send(Request::ProbeP2p(id.clone())).is_ok() {
            self.probes.insert(id, Probe::Testing);
            cx.notify();
        }
    }

    fn active_invite_key(&self) -> Option<ActiveInviteKey> {
        let form = self.gateway_form.as_ref()?;
        if form.saved.is_some() || form.pending.is_some() {
            return None;
        }
        match &form.parsed {
            Some(Ok(parsed)) => Some(ActiveInviteKey::of(parsed)),
            _ => None,
        }
    }

    fn has_unsaved_config_edits(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(config::ConfigPage::has_unsaved_changes)
    }

    fn has_unsaved_settings_work(&self) -> bool {
        !self.interactive()
            || (self.page.on_gateway()
                && (self.editor.is_some() || self.has_unsaved_config_edits()))
    }

    fn p2p_occupancy<'a>(
        &self,
        active_key: &'a Option<ActiveInviteKey>,
        cx: &App,
    ) -> FormOccupancy<'a> {
        if self.pairing.is_some() {
            FormOccupancy::PairingInFlight
        } else if self.has_unsaved_settings_work() {
            FormOccupancy::SettingsBusy
        } else if let Some(form) = &self.gateway_form {
            if form.saved.is_some() || form.has_unsaved_connection_input(cx) {
                FormOccupancy::EditingSavedGateway
            } else if let Some(key) = active_key.as_ref() {
                FormOccupancy::HasValidInvite(key)
            } else {
                FormOccupancy::Ready
            }
        } else {
            FormOccupancy::Ready
        }
    }

    fn sync_hinted_name(form: &mut GatewayForm, hint: Option<String>, cx: &mut Context<Self>) {
        let typed = form.name.read(cx).content.clone();
        if let Some(next) = pairing::next_hinted_name(
            &typed,
            form.hinted_name.as_deref(),
            hint.as_deref(),
            form.name_edited,
        ) {
            form.hinted_name = next.clone();
            form.set_name_silently(next.unwrap_or_default(), cx);
        }
    }

    fn apply_loaded_p2p_input(
        &mut self,
        parsed: P2pPairingInput,
        source: PairingSource,
        cx: &mut Context<Self>,
    ) {
        let has_other_gateways = !self.gateways.is_empty();
        let gateways_loaded = self.gateways_loaded;
        let Some(form) = &mut self.gateway_form else {
            return;
        };
        let hint = parsed.preview.name_hint.clone();
        form.cancel_active_image_decode();
        form.mode = Mode::P2p;
        form.source = source;
        form.invite_loaded_independently = true;
        form.pending = None;
        form.parsed = Some(Ok(parsed));
        form.pending_replacement = None;
        form.multi_qr_choices.clear();
        form.image_error = None;
        form.camera_denied = false;
        form.make_active = if gateways_loaded {
            pairing::default_make_active(source, has_other_gateways)
        } else {
            !source.is_external_link()
        };
        form.make_active_touched = false;
        // Keep the opaque `P2pInviteSecret` out of the text field (never call `reveal()`).
        form.clear_invite_field_silently(cx);
        Self::sync_hinted_name(form, hint, cx);
        self.deferred_pair_link = None;
        self.pending_p2p_focus = true;
        if self.error {
            self.status.clear();
            self.error = false;
        }
    }

    /// Routes an OS `hermes-p2p://pair` link into the Gateways → Add Gateway (P2P) confirmation
    /// flow without ever auto-redeeming, silently replacing a ready invite, or wiping unrelated
    /// Settings work (D3 / E1 / Claude 2).
    pub fn handle_incoming_pair_link(
        &mut self,
        incoming: IncomingPairLink,
        cx: &mut Context<Self>,
    ) {
        let active_key = self.active_invite_key();
        let occupancy = self.p2p_occupancy(&active_key, cx);
        let incoming_key = incoming.key();
        let decision = decide_route(
            occupancy,
            matches!(incoming, IncomingPairLink::Valid(_)),
            incoming_key.as_ref(),
        );
        match (incoming, decision) {
            (IncomingPairLink::Valid(parsed), RouteDecision::Load) => {
                self.stop_camera();
                if self.page != Page::Gateways {
                    self.reset_page();
                    self.page = Page::Gateways;
                    self.probe_all(cx);
                }
                if self.gateway_form.is_none()
                    || self.gateway_form.as_ref().is_some_and(|f| f.saved.is_some())
                {
                    self.gateway_form = Some(self.new_gateway_form(None, cx));
                }
                self.apply_loaded_p2p_input(parsed, PairingSource::ExternalLink, cx);
            }
            (IncomingPairLink::Error { message, .. }, RouteDecision::Load) => {
                self.stop_camera();
                if self.page != Page::Gateways {
                    self.reset_page();
                    self.page = Page::Gateways;
                    self.probe_all(cx);
                }
                if self.gateway_form.is_none()
                    || self.gateway_form.as_ref().is_some_and(|f| f.saved.is_some())
                {
                    self.gateway_form = Some(self.new_gateway_form(None, cx));
                }
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                    form.reset_invite_state(cx);
                    form.mode = Mode::P2p;
                    form.source = PairingSource::ExternalLink;
                    form.pending = None;
                    form.parsed = Some(Err(message));
                }
                self.deferred_pair_link = None;
                self.pending_p2p_focus = true;
                self.status.clear();
                self.error = false;
            }
            (_, RouteDecision::DuplicateNoOp) => {
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                }
                if self.page != Page::Gateways {
                    self.reset_page();
                    self.page = Page::Gateways;
                    self.probe_all(cx);
                }
                self.pending_p2p_focus = true;
            }
            (IncomingPairLink::Valid(parsed), RouteDecision::PromptReplace) => {
                self.stop_camera();
                if self.page != Page::Gateways {
                    self.reset_page();
                    self.page = Page::Gateways;
                    self.probe_all(cx);
                }
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                    form.pending_replacement = Some((parsed, PairingSource::ExternalLink));
                }
                self.status.clear();
                self.error = false;
            }
            (IncomingPairLink::Valid(parsed), RouteDecision::DeferWhileBusy(notice)) => {
                // Preserve all unrelated Settings work (confirm_prompt, editor, config, in_flight)
                // untouched; show a non-destructive notice and let the user explicitly open the
                // pairing form once ready.
                if self.deferred_pair_link.is_none() {
                    self.deferred_pair_link = Some(parsed);
                }
                if self.status.is_empty() || !self.error {
                    self.status = notice.into();
                    self.error = false;
                }
            }
            (IncomingPairLink::Error { message, .. }, RouteDecision::ErrorNoticeWithoutReplacing) => {
                self.status = message;
                self.error = true;
            }
            (_, RouteDecision::BusyNotice(notice)) => {
                self.status = notice.into();
                self.error = false;
            }
            // Exhaustive safety fallback; `decide_route` never pairs valid/invalid inconsistently.
            _ => {}
        }
        cx.notify();
    }

    fn open_deferred_pair_link(&mut self, cx: &mut Context<Self>) {
        if !self.interactive() || self.pairing.is_some() {
            return;
        }
        let Some(parsed) = self.deferred_pair_link.take() else {
            return;
        };
        self.stop_camera();
        // Clear any off-screen editor/page state (e.g. SOUL.md editor on Persona) so the first
        // Escape on the P2P form dismisses `gateway_form` directly (Agy 3 / Claude nit).
        if self.page != Page::Gateways {
            self.reset_page();
            self.page = Page::Gateways;
            self.probe_all(cx);
        } else {
            self.editor = None;
        }
        let active_key = self.active_invite_key();
        let incoming_key = ActiveInviteKey::of(&parsed);
        let form_occupancy = if let Some(form) = &self.gateway_form {
            if form.saved.is_some() || form.has_unsaved_connection_input(cx) {
                FormOccupancy::EditingSavedGateway
            } else if let Some(key) = active_key.as_ref() {
                FormOccupancy::HasValidInvite(key)
            } else {
                FormOccupancy::Ready
            }
        } else {
            FormOccupancy::Ready
        };
        match decide_route(form_occupancy, true, Some(&incoming_key)) {
            RouteDecision::Load => {
                if self.gateway_form.is_none()
                    || self.gateway_form.as_ref().is_some_and(|f| f.saved.is_some())
                {
                    self.gateway_form = Some(self.new_gateway_form(None, cx));
                }
                self.apply_loaded_p2p_input(parsed, PairingSource::ExternalLink, cx);
            }
            RouteDecision::DuplicateNoOp => {
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                }
                self.pending_p2p_focus = true;
            }
            RouteDecision::PromptReplace => {
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                    form.pending_replacement = Some((parsed, PairingSource::ExternalLink));
                }
            }
            _ => {}
        }
        self.status.clear();
        self.error = false;
        cx.notify();
    }

    fn route_p2p_candidate(
        &mut self,
        parsed: P2pPairingInput,
        source: PairingSource,
        cancel_image: bool,
        cx: &mut Context<Self>,
    ) {
        let active_key = self.active_invite_key();
        let key = ActiveInviteKey::of(&parsed);
        let decision = decide_route(self.p2p_occupancy(&active_key, cx), true, Some(&key));
        if cancel_image && decision.cancels_active_image_decode() {
            self.stop_camera();
            if let Some(form) = &mut self.gateway_form {
                form.cancel_active_image_decode();
            }
        }
        match decision {
            RouteDecision::Load => self.apply_loaded_p2p_input(parsed, source, cx),
            RouteDecision::DuplicateNoOp => {
                self.status = "This invite is already loaded.".into();
                self.error = false;
            }
            RouteDecision::PromptReplace => {
                if let Some(form) = &mut self.gateway_form {
                    form.pending_replacement = Some((parsed, source));
                    form.image_error = None;
                }
            }
            RouteDecision::BusyNotice(notice) | RouteDecision::DeferWhileBusy(notice) => {
                self.status = notice.into();
                self.error = false;
            }
            RouteDecision::ErrorNoticeWithoutReplacing => {}
        }
    }

    fn handle_decoded_qr(
        &mut self,
        result: Result<QrDecodeResult, QrImageError>,
        source: PairingSource,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(QrDecodeResult::Single(parsed)) => {
                self.route_p2p_candidate(parsed, source, false, cx);
            }
            Ok(QrDecodeResult::Multiple(candidates)) => {
                if let Some(form) = &mut self.gateway_form {
                    form.multi_qr_choices = candidates;
                    form.multi_qr_source = source;
                    form.image_error = None;
                }
            }
            Err(err) => {
                if let Some(form) = &mut self.gateway_form {
                    form.image_error = Some(err.message());
                    form.multi_qr_choices.clear();
                }
            }
        }
        cx.notify();
    }

    fn p2p_form_accepts_image_import(&self) -> bool {
        self.interactive()
            && self.pairing.is_none()
            && self.gateway_form.as_ref().is_some_and(|f| {
                f.saved.is_none() && f.mode == Mode::P2p && f.pending.is_none()
            })
    }

    fn p2p_form_ready_for_import(&self) -> bool {
        self.p2p_form_accepts_image_import()
            && self
                .gateway_form
                .as_ref()
                .is_some_and(|f| !f.image_decode.is_active())
    }

    fn stop_camera(&mut self) -> bool {
        let session_id = self.gateway_form.as_mut().and_then(|form| {
            form._camera_task = None;
            form.camera_session.take()
        });
        if let Some(session_id) = session_id {
            crate::p2p::camera::stop_session(session_id);
            true
        } else {
            false
        }
    }

    fn p2p_start_camera(&mut self, cx: &mut Context<Self>) {
        if !self.p2p_form_ready_for_import() {
            return;
        }
        self.stop_camera();
        if let Some(form) = &mut self.gateway_form {
            form.image_error = None;
            form.camera_denied = false;
            form.multi_qr_choices.clear();
        }
        match crate::p2p::camera::start() {
            Ok((session_id, mut events)) => {
                let task = cx.spawn(async move |this, cx| {
                    while let Some(event) = events.recv().await {
                        let keep = this
                            .update(cx, |this, cx| {
                                let matches = this
                                    .gateway_form
                                    .as_ref()
                                    .is_some_and(|f| f.camera_session == Some(session_id));
                                if !matches {
                                    return false;
                                }
                                match event {
                                    CameraEvent::Decoded { result, .. } => {
                                        if let Some(form) = &mut this.gateway_form {
                                            form.camera_session = None;
                                            form.camera_denied = false;
                                        }
                                        this.pending_p2p_focus = true;
                                        this.handle_decoded_qr(
                                            Ok(result),
                                            PairingSource::Camera,
                                            cx,
                                        );
                                        false
                                    }
                                    CameraEvent::PermissionDenied { .. } => {
                                        if let Some(form) = &mut this.gateway_form {
                                            form.camera_session = None;
                                            form.camera_denied = true;
                                            form.image_error =
                                                Some(CAMERA_PERMISSION_DENIED_HINT.into());
                                        }
                                        this.pending_p2p_focus = true;
                                        cx.notify();
                                        false
                                    }
                                    CameraEvent::Unavailable { message, .. } => {
                                        if let Some(form) = &mut this.gateway_form {
                                            form.camera_session = None;
                                            form.camera_denied = false;
                                            form.image_error = Some(message);
                                        }
                                        this.pending_p2p_focus = true;
                                        cx.notify();
                                        false
                                    }
                                    CameraEvent::Cancelled { .. } => {
                                        if let Some(form) = &mut this.gateway_form {
                                            form.camera_session = None;
                                        }
                                        this.pending_p2p_focus = true;
                                        cx.notify();
                                        false
                                    }
                                }
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                    // Defense-in-depth: if the channel ever closed without a terminal event,
                    // never leave the UI stuck showing "Camera scanner open…" (Claude 4 / Agy 2).
                    let _ = this.update(cx, |this, cx| {
                        if let Some(form) = &mut this.gateway_form
                            && form.camera_session == Some(session_id)
                        {
                            form.camera_session = None;
                            this.pending_p2p_focus = true;
                            cx.notify();
                        }
                    });
                });
                if let Some(form) = &mut self.gateway_form {
                    form.camera_session = Some(session_id);
                    form._camera_task = Some(task);
                }
            }
            Err(message) => {
                if let Some(form) = &mut self.gateway_form {
                    form.image_error = Some(message);
                }
            }
        }
        cx.notify();
    }

    fn p2p_run_image_decode<F>(&mut self, decode: F, cx: &mut Context<Self>)
    where
        F: FnOnce(Arc<AtomicBool>, Option<Arc<AtomicBool>>) -> Result<QrDecodeResult, QrImageError>
            + Send
            + 'static,
    {
        if !self.p2p_form_accepts_image_import() {
            return;
        }
        // Check for any draining worker OTHER than this form's own active decode before cancelling
        // it, then cancel our active decode and exclude its slot from the worker drain gate so a
        // user-initiated replace never rejects itself with "Still finishing the previous image".
        let active_cancel = self
            .gateway_form
            .as_ref()
            .and_then(|form| form.image_decode.active_cancel_token());
        if crate::p2p::qr_image::has_draining_decode_worker_excluding(active_cancel.as_ref()) {
            if let Some(form) = &mut self.gateway_form {
                form.image_error = Some(QrImageError::PreviousDecodeStillFinishing.message());
            }
            cx.notify();
            return;
        }
        let replaced_cancel = self
            .gateway_form
            .as_mut()
            .and_then(GatewayForm::cancel_active_image_decode_returning_token);
        self.stop_camera();
        let Some(form) = &mut self.gateway_form else {
            return;
        };
        let form_id = form.form_id;
        let (ticket, cancel) = form.image_decode.start(&mut self.image_guard, form_id);
        form.image_error = None;
        form.camera_denied = false;
        let worker_cancel = cancel.clone();
        let io = cx
            .background_executor()
            .spawn(async move { decode(worker_cancel, replaced_cancel) });
        let timeout = cx
            .background_executor()
            .timer(crate::p2p::qr_image::DEFAULT_DECODE_BUDGET + Duration::from_millis(250));
        cx.spawn(async move |this, cx| {
            let result = tokio::select! {
                biased;
                res = io => res,
                _ = timeout => {
                    cancel.store(true, Ordering::Release);
                    Err(QrImageError::TimedOut)
                }
            };
            let _ = this.update(cx, |this, cx| {
                let matched = this.gateway_form.as_mut().is_some_and(|f| {
                    f.saved.is_none()
                        && f.mode == Mode::P2p
                        && f.image_decode.take_if_matches(f.form_id, ticket)
                });
                if !matched {
                    return;
                }
                this.handle_decoded_qr(result, PairingSource::Image, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn p2p_decode_image_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.p2p_run_image_decode(
            move |worker_cancel, replaced_cancel| {
                crate::p2p::decode_qr_image_bytes_replacing(&bytes, worker_cancel, replaced_cancel)
            },
            cx,
        );
    }

    fn p2p_decode_clipboard_tiff(&mut self, tiff_bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.p2p_run_image_decode(
            move |worker_cancel, replaced_cancel| {
                crate::p2p::decode_qr_clipboard_tiff_replacing(
                    &tiff_bytes,
                    worker_cancel,
                    replaced_cancel,
                )
            },
            cx,
        );
    }

    fn p2p_decode_image_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.p2p_run_image_decode(
            move |worker_cancel, replaced_cancel| {
                crate::p2p::decode_qr_image_file_replacing(&path, worker_cancel, replaced_cancel)
            },
            cx,
        );
    }

    fn p2p_dropped_files(&mut self, files: &ExternalPaths, cx: &mut Context<Self>) {
        if !self.p2p_form_accepts_image_import() {
            return;
        }
        let paths = files.paths();
        if paths.len() != 1 {
            if let Some(form) = &mut self.gateway_form {
                form.cancel_active_image_decode();
                form.image_error = Some("Drop a single QR image file at a time.".into());
            }
            cx.notify();
            return;
        }
        self.p2p_decode_image_file(paths[0].clone(), cx);
    }

    fn p2p_choose_image(&mut self, cx: &mut Context<Self>) {
        if !self.p2p_form_accepts_image_import() {
            return;
        }
        let Some(form_id) = self.gateway_form.as_ref().map(|f| f.form_id) else {
            return;
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose QR image (PNG or JPEG)".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = selection.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let same_form = this
                    .gateway_form
                    .as_ref()
                    .is_some_and(|f| f.form_id == form_id);
                if !same_form || !this.p2p_form_accepts_image_import() {
                    return;
                }
                this.pending_p2p_focus = true;
                match result {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.p2p_decode_image_file(path, cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Ok(None) => {
                        cx.notify();
                    }
                    Err(_) => {
                        if let Some(form) = &mut this.gateway_form {
                            form.image_error = Some("Could not open the image picker.".into());
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Reads plain text natively on macOS (`NSPasteboard::stringForType(NSPasteboardTypeString)`,
    /// never touching image data or GPUI's `read_from_clipboard()`) and pastes it into a focused
    /// non-invite text field (`Gateway name` or `Operator name`). Returns `true` when handled
    /// (caller must stop propagation so GPUI `Composer::paste` does not run).
    fn p2p_paste_text_into_field(
        &mut self,
        field: &Entity<Composer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(all(target_os = "macos", not(test)))]
        {
            if let BoundedPasteboardText::Text(text) =
                crate::p2p::pasteboard::read_text_bounded(MAX_CLIPBOARD_TEXT_BYTES)
                && !text.is_empty()
            {
                field.update(cx, |editor, cx| editor.paste_text(&text, window, cx));
            }
            true
        }
        #[cfg(not(all(target_os = "macos", not(test))))]
        {
            let _ = (field, window, cx);
            false
        }
    }

    /// Reads plain text natively on macOS (`NSPasteboard::stringForType(NSPasteboardTypeString)`)
    /// and pastes it into the invite field when no valid invite is loaded yet (never entering the
    /// image path). Returns `true` when handled natively.
    fn p2p_paste_text_into_invite_field(
        &mut self,
        invite: &Entity<Composer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(all(target_os = "macos", not(test)))]
        {
            match crate::p2p::pasteboard::read_text_bounded(MAX_CLIPBOARD_TEXT_BYTES) {
                BoundedPasteboardText::Text(text) if !text.is_empty() => {
                    invite.update(cx, |editor, cx| editor.paste_text(&text, window, cx));
                }
                BoundedPasteboardText::TooLarge => {
                    if let Some(form) = &mut self.gateway_form {
                        form.cancel_active_image_decode();
                        form.image_error = Some(CLIPBOARD_TEXT_TOO_LARGE_ERROR.into());
                    }
                    cx.notify();
                }
                BoundedPasteboardText::Text(_) | BoundedPasteboardText::None => {}
            }
            true
        }
        #[cfg(not(all(target_os = "macos", not(test))))]
        {
            let _ = (invite, window, cx);
            false
        }
    }

    /// Reads plain text only (never touching images) when the invite field is focused while a
    /// valid invite is already loaded, applying confirmation replacement protection.
    fn p2p_paste_text_only_protected(&mut self, cx: &mut Context<Self>) {
        if !self.p2p_form_accepts_image_import() {
            return;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        let read = crate::p2p::pasteboard::read_text_bounded(MAX_CLIPBOARD_TEXT_BYTES);
        #[cfg(not(all(target_os = "macos", not(test))))]
        let read = match cx.read_from_clipboard().and_then(|c| c.text()) {
            Some(text) if text.len() > MAX_CLIPBOARD_TEXT_BYTES => BoundedPasteboardText::TooLarge,
            Some(text) => BoundedPasteboardText::Text(text),
            None => BoundedPasteboardText::None,
        };
        match read {
            BoundedPasteboardText::Text(text) => {
                let _ = self.p2p_apply_pasted_text(text, cx);
            }
            BoundedPasteboardText::TooLarge => {
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                    form.image_error = Some(CLIPBOARD_TEXT_TOO_LARGE_ERROR.into());
                }
                cx.notify();
            }
            BoundedPasteboardText::None => {}
        }
    }

    /// Applies pasted text to the P2P form with full replacement protection, cancelling any
    /// running image decode (bumping its generation) so a late decode cannot clobber the loaded
    /// invite or replacement prompt (Claude 3).
    fn p2p_apply_pasted_text(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let trimmed = trimmed.to_owned();
        let active_key = self.active_invite_key();
        if active_key.is_some() {
            match pairing::read_pairing_input(&trimmed) {
                Some(Ok(parsed)) => {
                    self.route_p2p_candidate(parsed, PairingSource::Manual, true, cx);
                    cx.notify();
                    return true;
                }
                Some(Err(err)) => {
                    if let Some(form) = &mut self.gateway_form {
                        form.cancel_active_image_decode();
                        form.image_error = Some(err.message().to_owned());
                    }
                    cx.notify();
                    return true;
                }
                None => return false,
            }
        }
        if let Some(form) = &mut self.gateway_form {
            form.cancel_active_image_decode();
            let invite = form.invite.clone();
            invite.update(cx, |field, cx| field.restore_draft(trimmed, cx));
        }
        true
    }

    /// Reads an image, image file, or pairing text from the clipboard for the P2P add-gateway form
    /// ONLY (when the P2P form itself has focus, no text field is focused, or the Paste button is
    /// clicked). Images are decoded strictly in memory — never written to the media cache.
    ///
    /// On macOS, performs ONE single native `NSPasteboard` read sequence via `p2p::pasteboard`
    /// (`stringForType:NSPasteboardTypeString` + bounded image check) and NEVER calls GPUI's
    /// `cx.read_from_clipboard()`. Returns `true` when the paste was consumed.
    fn p2p_paste_from_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.p2p_form_accepts_image_import() {
            return false;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        let payload = crate::p2p::pasteboard::read_p2p_pasteboard();
        #[cfg(not(all(target_os = "macos", not(test))))]
        let payload = read_gpui_clipboard_for_p2p(cx.read_from_clipboard());

        match payload {
            P2pPasteboardPayload::Files(external_paths) => {
                if external_paths.len() != 1 {
                    if let Some(form) = &mut self.gateway_form {
                        form.cancel_active_image_decode();
                        form.image_error = Some("Paste one QR image file at a time.".into());
                    }
                    cx.notify();
                } else {
                    self.p2p_decode_image_file(external_paths[0].clone(), cx);
                }
                true
            }
            P2pPasteboardPayload::Image(image_pick) => match image_pick {
                ClipboardImagePick::Allowed { bytes, .. } => {
                    self.p2p_decode_image_bytes(bytes, cx);
                    true
                }
                ClipboardImagePick::TiffOnly(tiff_bytes) => {
                    self.p2p_decode_clipboard_tiff(tiff_bytes, cx);
                    true
                }
                ClipboardImagePick::TooLarge => {
                    if let Some(form) = &mut self.gateway_form {
                        form.cancel_active_image_decode();
                    }
                    self.handle_decoded_qr(
                        Err(QrImageError::FileTooLarge),
                        PairingSource::Image,
                        cx,
                    );
                    true
                }
                ClipboardImagePick::Unsupported => {
                    if let Some(form) = &mut self.gateway_form {
                        form.cancel_active_image_decode();
                    }
                    self.handle_decoded_qr(
                        Err(QrImageError::UnsupportedFormat),
                        PairingSource::Image,
                        cx,
                    );
                    true
                }
                ClipboardImagePick::None => false,
            },
            P2pPasteboardPayload::Text(text) => self.p2p_apply_pasted_text(text, cx),
            P2pPasteboardPayload::TextTooLarge => {
                if let Some(form) = &mut self.gateway_form {
                    form.cancel_active_image_decode();
                    form.image_error = Some(CLIPBOARD_TEXT_TOO_LARGE_ERROR.into());
                }
                cx.notify();
                true
            }
            P2pPasteboardPayload::Empty => false,
        }
    }

    fn invite_changed(&mut self, invite: Entity<Composer>, cx: &mut Context<Self>) {
        let has_other_gateways = !self.gateways.is_empty();
        let gateways_loaded = self.gateways_loaded;
        let active_key = self.active_invite_key();
        let Some(form) = &mut self.gateway_form else {
            return;
        };
        let rev = invite.read(cx).content_revision;
        let text_changed = rev != form.last_invite_revision;
        form.last_invite_revision = rev;
        let parsed_raw = if text_changed {
            let raw = Zeroizing::new(invite.read(cx).content.clone());
            pairing::read_pairing_input(&raw)
        } else {
            None
        };
        let incoming_key = match &parsed_raw {
            Some(Ok(parsed)) => Some(ActiveInviteKey::of(parsed)),
            _ => None,
        };
        let decision = decide_invite_field_edit(
            text_changed,
            form.invite_loaded_independently,
            active_key.as_ref(),
            parsed_raw.is_none(),
            incoming_key.as_ref(),
        );
        if decision.cancels_active_image_decode() {
            form.cancel_active_image_decode();
        }
        let mut clear_invite_field = false;
        match decision {
            InviteEditDecision::IgnoreNonTextEvent => return,
            InviteEditDecision::ClearManual => {
                form.parsed = None;
                form.invite_loaded_independently = false;
                form.image_error = None;
            }
            InviteEditDecision::KeepLoadedIndependent => {}
            InviteEditDecision::LoadManual => {
                if let Some(Ok(parsed)) = parsed_raw {
                    let hint = parsed.preview.name_hint.clone();
                    form.source = PairingSource::Manual;
                    form.invite_loaded_independently = false;
                    form.pending = None;
                    form.parsed = Some(Ok(parsed));
                    form.image_error = None;
                    form.camera_denied = false;
                    form.multi_qr_choices.clear();
                    form.pending_replacement = None;
                    if gateways_loaded && !form.make_active_touched {
                        form.make_active = pairing::default_make_active(
                            PairingSource::Manual,
                            has_other_gateways,
                        );
                    }
                    Self::sync_hinted_name(form, hint, cx);
                }
            }
            InviteEditDecision::DuplicateKeepCurrent => {
                if form.invite_loaded_independently {
                    clear_invite_field = true;
                }
                self.status = "This invite is already loaded.".into();
                self.error = false;
            }
            InviteEditDecision::PromptReplaceKeepCurrent => {
                if let Some(Ok(parsed)) = parsed_raw {
                    form.pending_replacement = Some((parsed, PairingSource::Manual));
                    form.image_error = None;
                }
                // Clearing the text field while keeping the active confirmation (and pending
                // replacement) means the active invite now lives independently of field contents,
                // so clicking the empty field must never erase it (Codex 3).
                form.invite_loaded_independently = true;
                clear_invite_field = true;
            }
            InviteEditDecision::ShowManualError => {
                if let Some(Err(err)) = parsed_raw {
                    form.source = PairingSource::Manual;
                    form.invite_loaded_independently = false;
                    form.parsed = Some(Err(err.message().to_owned()));
                    form.image_error = None;
                    form.camera_denied = false;
                    form.multi_qr_choices.clear();
                }
            }
            InviteEditDecision::ShowErrorKeepCurrent => {
                if let Some(Err(err)) = parsed_raw {
                    form.image_error = Some(err.message().to_owned());
                }
                clear_invite_field = true;
            }
        }
        if clear_invite_field && let Some(form) = &mut self.gateway_form {
            form.clear_invite_field_silently(cx);
        }
        if matches!(
            decision,
            InviteEditDecision::LoadManual
                | InviteEditDecision::DuplicateKeepCurrent
                | InviteEditDecision::PromptReplaceKeepCurrent
        ) {
            self.stop_camera();
        }
        if self.error
            && matches!(
                decision,
                InviteEditDecision::ClearManual
                    | InviteEditDecision::LoadManual
                    | InviteEditDecision::PromptReplaceKeepCurrent
            )
        {
            self.status.clear();
            self.error = false;
        }
        cx.notify();
    }

    /// Redeems the invite using the opaque `P2pInviteSecret`: the core makes this Mac's device
    /// key, has the server admit it, and saves the gateway. Never reveals the bearer secret.
    fn pair(&mut self, cx: &mut Context<Self>) {
        if self.pairing.is_some() || !self.gateways_loaded {
            return;
        }
        self.stop_camera();
        let Some(form) = &self.gateway_form else {
            return;
        };
        let Some(Ok(parsed)) = &form.parsed else {
            return;
        };
        let secret = parsed.secret.clone();
        let make_active = self.gateways.is_empty() || form.make_active;
        let name = form.name.read(cx).content.trim().to_owned();
        let operator = form.operator.read(cx).content.trim().to_owned();
        if let Some(hint) = pairing::validate_gateway_identity(&name, &operator) {
            self.status = hint.into();
            self.error = true;
            cx.notify();
            return;
        }
        self.pairings = self.pairings.wrapping_add(1);
        let id = self.pairings;
        let request = Request::PairP2p {
            id,
            secret,
            name: Some(name),
            operator,
            make_active,
        };
        if self.requests.send(request).is_ok() {
            self.pairing = Some((id, None));
            self.status.clear();
            self.error = false;
        } else {
            self.status = "The gateway worker stopped.".into();
            self.error = true;
        }
        cx.notify();
    }

    fn save_gateway(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.gateway_form else {
            return;
        };
        match form.draft(cx) {
            Ok(draft) => self.registry(RegistryWork::Save(Box::new(draft)), cx),
            Err(message) => {
                self.status = message;
                self.error = true;
                cx.notify();
            }
        }
    }

    pub fn open_edit_gateway(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.interactive() { return; }
        self.stop_camera();
        self.page = Page::Gateways;
        self.reset_page();
        if let Some(config) = self.gateways.iter().find(|g| g.id == id).cloned() { self.edit_gateway(Some(&config), cx); }
        cx.notify();
    }

    fn start_password_auth(&mut self, signing_in: bool, work: AuthWork, cx: &mut Context<Self>) {
        if !self.interactive() { return; }
        self.auth_seq = self.auth_seq.wrapping_add(1);
        let id = self.auth_seq;
        if self.requests.send(Request::PasswordAuth { id, work }).is_ok() {
            (self.auth_work, self.status, self.error) = (Some((id, signing_in)), String::new(), false);
        } else {
            (self.status, self.error) = ("The gateway worker stopped.".into(), true);
        }
        cx.notify();
    }

    fn sign_in_gateway(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.gateway_form else { return };
        let username = form.auth_username.read(cx).content.trim().to_owned();
        let Some(password) = form.password.take() else { return };
        match form.draft(cx) {
            Ok(draft) => self.start_password_auth(true, AuthWork::SignIn { draft: Box::new(draft), username, password }, cx),
            Err(message) => { (self.status, self.error) = (message, true); cx.notify(); }
        }
    }

    pub fn password_auth_received(&mut self, id: u64, result: Result<AuthOutcome, String>, cx: &mut Context<Self>) {
        if self.auth_work.is_none_or(|(active, _)| active != id) { return; }
        self.auth_work = None;
        match result {
            Ok(AuthOutcome::SignedIn(gateway)) => {
                (self.gateway_form, self.pending_focus_restore, self.error) = (None, None, false);
                self.status = gateway.auth_username.as_deref()
                    .map_or_else(|| "Signed in.".into(), |u| format!("Signed in as {u}."));
                if !gateway.paused { cx.emit(Event::Connect(gateway.id)); }
            }
            Ok(AuthOutcome::SignedOut) => {
                if let Some(form) = &mut self.gateway_form { (form.password, form.re_sign_in) = (None, false); }
                (self.status, self.error) = ("Signed out on this device.".into(), false);
            }
            Err(error) => { (self.status, self.error) = (error, true); }
        }
        cx.notify();
    }

    /// Shows what the gateway sent; `after_write` when a write (a save, a reset, an import) came
    /// back with it.
    fn set_data(&mut self, data: Data, after_write: bool, cx: &mut Context<Self>) {
        match data {
            Data::Config { json, schema } => {
                self.config_loaded(json, schema, after_write, cx);
                return;
            }
            Data::ConfigExport(json) => {
                self.config_exported(json, cx);
                return;
            }
            Data::Soul {
                ref name,
                ref content,
            } => {
                self.editor = Some(Editor::new(
                    EditorKind::Soul {
                        id: name.clone(),
                        base: content.clone(),
                    },
                    "SOUL.md",
                    content,
                    cx,
                ));
                return;
            }
            Data::SkillContent(ref skill) => {
                self.editor = Some(Editor {
                    kind: EditorKind::ReadOnly(skill.content.clone()),
                    title: skill.name.clone(),
                    inputs: Vec::new(),
                });
                return;
            }
            Data::Profiles(ref entries) => {
                let names = entries
                    .iter()
                    .map(|entry| entry.name.clone())
                    .collect::<Vec<_>>();
                if !names.is_empty() {
                    if !names.contains(&self.profile) {
                        self.profile = names
                            .iter()
                            .find(|name| name.as_str() == "default")
                            .unwrap_or(&names[0])
                            .clone();
                    }
                    self.profiles = names;
                }
            }
            Data::ConfirmModel {
                model,
                provider,
                message,
            } => {
                self.editor = Some(Editor {
                    kind: EditorKind::ConfirmModel { model, provider },
                    title: message,
                    inputs: Vec::new(),
                });
                return;
            }
            _ => {}
        }
        self.data = Some(data);
    }

    fn choose_profile(&mut self, profile: String, cx: &mut Context<Self>) {
        if !self.interactive() || self.profile == profile {
            return;
        }
        self.profile = profile;
        self.reset_page();
        self.load_page(cx);
    }

    fn read_secret(
        &mut self,
        title: &'static str,
        description: String,
        preserve_whitespace: bool,
        form_id: Option<u64>,
        task: impl FnOnce(&mut Self, Zeroizing<String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.interactive() { return; }
        let (attempt, target) = (self.attempt, self.target());
        let seq = if form_id.is_some() {
            self.secret_prompt_seq = self.secret_prompt_seq.wrapping_add(1);
            self.secret_prompt_open = Some(self.secret_prompt_seq);
            self.secret_prompt_seq
        } else {
            self.in_flight = true;
            0
        };
        let io = cx.background_executor().spawn(async move { secure::read(title, &description) });
        cx.spawn(async move |this, cx| {
            let value = io.await;
            let _ = this.update(cx, |this, cx| {
                if form_id.is_some() {
                    if this.secret_prompt_open == Some(seq) { this.secret_prompt_open = None; }
                    if this.secret_prompt_seq != seq || this.gateway_form.as_ref().map(|f| f.form_id) != form_id {
                        cx.notify();
                        return;
                    }
                } else {
                    if this.attempt != attempt || this.target() != target { return; }
                    this.in_flight = false;
                }
                match value {
                    Ok(Some(value)) if gateway_auth::accept_secret_input(&value, preserve_whitespace) => task(this, value, cx),
                    Ok(Some(_)) => { (this.status, this.error) = ("Enter a value before saving.".into(), true); }
                    Ok(None) => {}
                    Err(error) => { (this.status, this.error) = (error, true); }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn edit_gateway(&mut self, gateway: Option<&GatewayConfig>, cx: &mut Context<Self>) {
        self.gateway_form = Some(self.new_gateway_form(gateway, cx));
        self.pending_p2p_focus = gateway.is_none();
        self.status.clear();
        cx.notify();
    }

    fn gateway_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_edit = self.interactive();
        if let Some(form) = &self.gateway_form {
            let stage = self.pairing.map(|(_, stage)| stage);
            let auth_busy = self.auth_work.map(|(_, signing_in)| signing_in);
            return form.render(
                can_edit,
                stage,
                auth_busy,
                !self.gateways.is_empty(),
                self.gateways_loaded,
                cx,
            );
        }
        let entries = self
            .gateways
            .iter()
            .map(|gateway| {
                let id = gateway.id.clone();
                let config = gateway.clone();
                let connect = id.clone();
                let pause_id = id.clone();
                let default = id.clone();
                let tested = id.clone();
                let name = gateway.name.clone();
                let p2p = gateway.is_p2p();
                let paused = gateway.paused;
                let location = if p2p {
                    pairing::summary(gateway)
                } else {
                    gateway
                        .ssh_host
                        .as_deref()
                        .filter(|_| gateway.is_ssh())
                        .map_or_else(
                            || address::redact_for_display(&gateway.endpoint),
                            |host| format!("SSH · {host}"),
                        )
                };
                let signed_out = gateway_auth::is_password_signed_out(gateway);
                let badges = [
                    ("Paused", paused, true),
                    ("Signed out", signed_out, true),
                    ("P2P", p2p, false),
                    ("Pending", gateway.p2p_pending, true),
                ];
                let probe = (!paused).then(|| self.probes.get(&gateway.id)).flatten();
                let can_test = can_edit && !paused && probe != Some(&Probe::Testing);
                let unpair = pairing::unpair_command(gateway);
                let sign_in_cfg = config.clone();
                gateway_row(name.clone(), &badges, location, paused)
                    .children(probe.map(probe_line))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .when(!paused && signed_out, |buttons| {
                                buttons.child(button("sign-in", "Sign in", true, can_edit).when(can_edit, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| this.edit_gateway(Some(&sign_in_cfg), cx)))
                                }))
                            })
                            .when(!paused && !signed_out, |buttons| {
                                buttons.child(button("connect", "Connect", false, can_edit).when(
                                    can_edit,
                                    |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.pending_focus_restore = None;
                                            cx.emit(Event::Connect(connect.clone()))
                                        }))
                                    },
                                ))
                            })
                            .child(
                                button(
                                    if paused { "resume" } else { "pause" },
                                    if paused { "Resume" } else { "Pause" },
                                    paused,
                                    can_edit,
                                )
                                .when(can_edit, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_gateway_paused(pause_id.clone(), !paused, cx)
                                    }))
                                }),
                            )
                            .child(button("edit", "Edit", false, can_edit).when(can_edit, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.edit_gateway(Some(&config), cx)
                                }))
                            }))
                            .when(p2p, |buttons| {
                                buttons.child(button("test", "Test", false, can_test).when(
                                    can_test,
                                    |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.probe(tested.clone(), cx)
                                        }))
                                    },
                                ))
                            })
                            .child(
                                button(
                                    "default",
                                    if gateway.is_active {
                                        "Default"
                                    } else {
                                        "Make default"
                                    },
                                    false,
                                    can_edit && !gateway.is_active,
                                )
                                .when(
                                    can_edit && !gateway.is_active,
                                    |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.registry(
                                                RegistryWork::MakeDefault(default.clone()),
                                                cx,
                                            )
                                        }))
                                    },
                                ),
                            )
                            .child(button("remove", "Remove…", false, can_edit).when(
                                can_edit,
                                |b| {
                                    b.on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_removal(
                                            window,
                                            &name,
                                            id.clone(),
                                            unpair.clone(),
                                            cx,
                                        );
                                    }))
                                },
                            )),
                    )
                    .id(SharedString::from(gateway.id.clone()))
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(entries)
            .child(div().flex().child(
                button("add-gateway", "Add gateway", true, can_edit).when(can_edit, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.edit_gateway(None, cx)))
                }),
            ))
            .into_any_element()
    }

    /// Asks before removing a gateway via an in-window modal whose initial keyboard focus sits on
    /// Cancel (so neither Return nor Space can accidentally confirm removal). A P2P gateway's
    /// device key goes with it, but its server lets this Mac in until it is unpaired there.
    fn confirm_removal(
        &mut self,
        window: &mut Window,
        name: &str,
        id: String,
        unpair: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (detail, actions) = match unpair {
            Some(command) => (
                pairing::unpair_removal_detail(&command),
                vec![
                    (
                        "Remove",
                        ConfirmAction::RemoveGateway {
                            id: id.clone(),
                            unpair: Some(command.clone()),
                            copy: false,
                        },
                    ),
                    (
                        "Remove and Copy Command",
                        ConfirmAction::RemoveGateway {
                            id,
                            unpair: Some(command),
                            copy: true,
                        },
                    ),
                ],
            ),
            None => (
                "This removes the saved connection from this Mac.".to_owned(),
                vec![(
                    "Remove",
                    ConfirmAction::RemoveGateway {
                        id,
                        unpair: None,
                        copy: false,
                    },
                )],
            ),
        };
        self.open_confirm(window, format!("Remove {name}?"), detail, actions, cx);
    }

    pub(super) fn confirm(
        &mut self,
        window: &mut Window,
        title: &str,
        detail: &str,
        accept: &'static str,
        action: ConfirmAction,
        cx: &mut Context<Self>,
    ) {
        self.open_confirm(
            window,
            title.to_owned(),
            detail.to_owned(),
            vec![(accept, action)],
            cx,
        );
    }

    fn open_confirm(
        &mut self,
        window: &mut Window,
        title: String,
        detail: String,
        actions: Vec<(&'static str, ConfirmAction)>,
        cx: &mut Context<Self>,
    ) {
        let previous_focus = window.focused(cx);
        let cancel_focus = cx.focus_handle().tab_stop(true);
        let action_focuses = (0..actions.len())
            .map(|_| cx.focus_handle().tab_stop(true))
            .collect();
        window.focus(&cancel_focus, cx);
        self.confirm_prompt = Some(ConfirmPrompt {
            title,
            detail,
            cancel_focus,
            action_focuses,
            previous_focus,
            actions,
            attempt: self.attempt,
            target: self.target(),
        });
        cx.notify();
    }

    fn close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(prompt) = self.confirm_prompt.take() else {
            return false;
        };
        // A declined toolset wipe shows the stored toolsets again.
        self.config_restore(cx);
        self.pending_focus_restore = None;
        if let Some(previous) = prompt.previous_focus {
            window.focus(&previous, cx);
        }
        cx.notify();
        true
    }

    fn run_confirm_action(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut prompt) = self.confirm_prompt.take() else {
            return;
        };
        self.pending_focus_restore = None;
        if let Some(previous) = prompt.previous_focus.take() {
            window.focus(&previous, cx);
        }
        if prompt.attempt != self.attempt || prompt.target != self.target() {
            cx.notify();
            return;
        }
        if index >= prompt.actions.len() {
            cx.notify();
            return;
        }
        let (_, action) = prompt.actions.swap_remove(index);
        match action {
            ConfirmAction::RemoveGateway { id, unpair, copy } => {
                self.unpair = unpair.map(|command| (command, copy));
                self.registry(RegistryWork::Remove(id), cx);
            }
            ConfirmAction::Config(confirmation) => self.config_confirmed(confirmation, cx),
            ConfirmAction::DeleteKey(key) => {
                self.perform(Work::DeleteKey(key), cx);
            }
        }
    }

    fn render_confirm_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.confirm_prompt.as_ref()?;
        let action_buttons = prompt
            .actions
            .iter()
            .zip(prompt.action_focuses.iter())
            .enumerate()
            .map(|(index, ((label, _), focus))| {
                div()
                    .id(("settings-confirm-action", index))
                    .track_focus(focus)
                    .role(gpui::Role::Button)
                    .aria_label(*label)
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .text_color(theme::danger())
                    .cursor_pointer()
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .hover(|b| b.bg(theme::hover()))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_confirm_action(index, window, cx);
                    }))
            });
        Some(
            div()
                .id("settings-confirm-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(gpui::rgba(0x00000055))
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_confirm(window, cx);
                }))
                .child(
                    div()
                        .id("settings-confirm-dialog")
                        .role(gpui::Role::Dialog)
                        .aria_label(prompt.title.clone())
                        .occlude()
                        .w(px(440.))
                        .max_w_full()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::surface())
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(prompt.title.clone()),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::muted())
                                .child(prompt.detail.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .id("settings-confirm-cancel")
                                        .track_focus(&prompt.cancel_focus)
                                        .role(gpui::Role::Button)
                                        .aria_label("Cancel")
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .text_sm()
                                        .bg(theme::selected())
                                        .font_weight(FontWeight::MEDIUM)
                                        .cursor_pointer()
                                        .focus_visible(|style| {
                                            style.border_2().border_color(theme::accent())
                                        })
                                        .hover(|b| b.bg(theme::hover()))
                                        .child("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_confirm(window, cx);
                                        })),
                                )
                                .children(action_buttons),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_deferred_pair_link_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let candidate = self.deferred_pair_link.as_ref()?;
        let can_open = self.interactive() && self.pairing.is_none();
        let can_dismiss = self.confirm_prompt.is_none();
        let label = match &candidate.preview.name_hint {
            Some(hint) => format!(
                "Server key {} · {} (unverified)",
                candidate.preview.server_fingerprint, hint
            ),
            None => format!("Server key {}", candidate.preview.server_fingerprint),
        };
        Some(
            div()
                .id("deferred-pair-link-banner")
                .border_1()
                .border_color(theme::warning())
                .bg(theme::warning_soft())
                .rounded_md()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::warning())
                        .child(theme::icon("triangle-alert", 13., theme::warning()))
                        .child(
                            "A pairing link was opened while you have unfinished work in Settings.",
                        ),
                )
                .child(
                    div()
                        .font_family(theme::FONT_MONO)
                        .text_xs()
                        .text_color(theme::text())
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("dismiss-deferred-pair-link", "Dismiss", false, can_dismiss)
                                .when(can_dismiss, |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        this.deferred_pair_link = None;
                                        if !this.error {
                                            this.status.clear();
                                        }
                                        cx.notify();
                                    }))
                                }),
                        )
                        .child(
                            button(
                                "open-deferred-pair-link",
                                "Open pairing form",
                                true,
                                can_open,
                            )
                            .when(can_open, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.open_deferred_pair_link(cx);
                                }))
                            }),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(previous) = self.pending_focus_restore.take()
            && self.confirm_prompt.is_none()
        {
            window.focus(&previous, cx);
        }
        if self.pending_p2p_focus && self.confirm_prompt.is_none() {
            self.pending_p2p_focus = false;
            if self.has_visible_p2p_add_form()
                && let Some(form) = &self.gateway_form
            {
                window.focus(&form.p2p_focus, cx);
            }
        }
        let modal_open = self.confirm_prompt.is_some();
        let enabled = self.interactive();
        // The core's tree for the pages built here (the settings sketch's desktop sidebar).
        let groups = crate::settings_nav::sidebar().iter().map(|group| {
            let pages = group.pages.iter().copied().map(|page| {
                sidebar_item(page, self.page == page, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| this.select(page, cx)))
                })
            });
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(match group.title {
                    Some(title) => div()
                        .px(px(10.))
                        .pt(px(8.))
                        .pb(px(2.))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::muted())
                        .child(title),
                    // About's group sits under no heading.
                    None => div().h(px(8.)),
                })
                .children(pages)
        });
        let back = div()
            .id("close-settings")
            .role(gpui::Role::Button)
            .aria_label("Back to chat")
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .mb(px(6.))
            .rounded(px(10.))
            .text_size(px(13.))
            .text_color(theme::muted())
            .when(!modal_open, |b| {
                b.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|b| b.bg(theme::hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stop_camera();
                        this.invalidate_secret_prompt();
                        if let Some(form) = &mut this.gateway_form {
                            form.cancel_active_image_decode();
                        }
                        this.pending_focus_restore = None;
                        this.pending_p2p_focus = false;
                        cx.emit(Event::Close)
                    }))
            })
            .when(modal_open, |b| b.aria_description("Disabled"))
            .child(theme::icon("arrow-left", 16., theme::muted()))
            .child("Back to chat");
        let sidebar = div()
            .id("settings-nav")
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .px(px(10.))
            .pt(px(4.))
            .pb(px(14.))
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::sidebar())
            .child(div().flex().flex_col().gap(px(2.)).child(back).children(groups));
        let profiles = self
            .profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| {
                let profile_id = profile.clone();
                button(
                    ("settings-profile", index),
                    profile.clone(),
                    self.profile == *profile,
                    enabled,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_profile(profile_id.clone(), cx)
                    }))
                })
            })
            .collect::<Vec<_>>();
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| self.connected_gateway.as_ref() == Some(&gateway.id))
            .map(|gateway| gateway.name.clone());
        let body = if self.page == Page::Gateways {
            self.gateway_panel(cx)
        } else if self.page == Page::TrustedSites {
            self.trusted_sites_panel(cx)
        } else if self.page == Page::General {
            self.general_panel(cx)
        } else if self.page == Page::Notifications {
            self.notifications_panel(cx)
        } else if self.page == Page::Storage {
            self.storage_panel(cx)
        } else if self.page == Page::BotRelay {
            self.bot_relay_panel(cx)
        } else if self.page == Page::About {
            self.about_panel()
        } else if self.connected_gateway.is_none() {
            div()
                .text_color(crate::theme::muted())
                .child("Connect a gateway to view these settings.")
                .into_any_element()
        } else if self.page == Page::Status {
            self.status_panel(cx)
        } else {
            self.remote_panel(cx)
        };
        let banner = self
            .in_flight
            .then_some("Working…".to_owned())
            .or_else(|| (!self.status.is_empty()).then_some(self.status.clone()));
        div()
            .relative()
            .size_full()
            .flex()
            .bg(crate::theme::window())
            .text_color(crate::theme::text())
            .capture_action(cx.listener(|this, _: &crate::window::FocusNext, window, cx| {
                if this.step_confirm_focus(true, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::window::FocusPrev, window, cx| {
                if this.step_confirm_focus(false, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(sidebar)
            .child(
                div()
                    .id("settings-content")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_4()
                            .pb_4()
                            .border_b_1()
                            .border_color(theme::border())
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(self.page.title()),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(theme::muted())
                                            .child(self.page.description()),
                                    ),
                            ),
                    )
                    .when(self.page.on_gateway() && gateway.is_some(), |content| {
                        content.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .text_sm()
                                .child(
                                    div()
                                        .text_color(crate::theme::muted())
                                        .child(gateway.unwrap_or_default()),
                                )
                                .children(profiles)
                                .child(button("refresh-settings", "Reload", false, enabled).when(
                                    enabled,
                                    |b| {
                                        b.on_click(cx.listener(|this, _, _, cx| {
                                            this.load_page(cx)
                                        }))
                                    },
                                )),
                        )
                    })
                    .children(banner.map(|text| {
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(if self.error {
                                crate::theme::danger_soft()
                            } else {
                                crate::theme::surface_alt()
                            })
                            .text_sm()
                            .text_color(if self.error {
                                crate::theme::danger()
                            } else {
                                crate::theme::muted()
                            })
                            .child(text)
                    }))
                    .children(self.render_deferred_pair_link_banner(cx))
                    .child(body),
            )
            .children(self.render_confirm_modal(cx))
    }
}

fn field(label: &str, value: &str, cx: &mut App) -> Entity<Composer> {
    cx.new(|cx| {
        let mut editor = Composer::new(cx);
        editor.submit_enabled = false;
        editor.set_placeholder(label.to_owned());
        editor.restore_draft(value.to_owned(), cx);
        editor
    })
}

fn labeled(label: &'static str, input: Entity<Composer>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .flex_1()
        .text_sm()
        .child(div().font_weight(FontWeight::MEDIUM).child(label))
        .child(input)
}

/// A field with a line about what it takes.
fn labeled_hint(
    label: &'static str,
    input: Entity<Composer>,
    hint: &'static str,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .flex_1()
        .text_sm()
        .child(div().font_weight(FontWeight::MEDIUM).child(label))
        .child(input)
        .child(div().text_xs().text_color(theme::muted()).child(hint))
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_selected(selected)
        .px_2()
        .py_1()
        .rounded_md()
        .text_sm()
        .when(selected, |b| {
            b.bg(crate::theme::selected())
                .font_weight(FontWeight::MEDIUM)
        })
        .when(enabled, |b| {
            b.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(crate::theme::accent()))
                .cursor_pointer()
                .hover(|b| b.bg(crate::theme::hover()))
        })
        .when(!enabled, |b| {
            b.aria_description("Disabled")
                .text_color(crate::theme::muted())
        })
        .child(label)
}

/// The sidebar's width (the settings sketch's 250 px column); the window's title strip above it
/// takes the same column.
pub(crate) const SIDEBAR_WIDTH: f32 = 250.;

/// A sidebar row: the page's icon and name, the selected one on the solid selection fill.
fn sidebar_item(page: Page, selected: bool, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let title = page.title();
    div()
        .id(("settings-page", page as usize))
        .role(gpui::Role::Button)
        .aria_label(title)
        .aria_selected(selected)
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .py(px(4.5))
        .rounded(px(10.))
        .text_size(px(13.5))
        .when(selected, |b| b.bg(theme::selected()).font_weight(FontWeight::MEDIUM))
        .when(enabled, |b| {
            b.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|b| b.bg(theme::hover()))
        })
        .when(!enabled, |b| b.aria_description("Disabled").text_color(theme::muted()))
        .child(theme::icon(
            crate::settings_nav::icon(page.id()),
            16.,
            if selected { theme::text() } else { theme::muted() },
        ))
        .child(title)
}

/// A button with an icon before its words.
fn icon_label_button(
    id: &'static str,
    icon: &'static str,
    label: &'static str,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_md()
        .text_sm()
        .when(enabled, |b| {
            b.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(crate::theme::accent()))
                .cursor_pointer()
                .hover(|b| b.bg(crate::theme::hover()))
        })
        .when(!enabled, |b| {
            b.aria_description("Disabled")
                .text_color(crate::theme::muted())
        })
        .child(theme::icon(
            icon,
            13.,
            if enabled {
                theme::muted()
            } else {
                theme::faint()
            },
        ))
        .child(label)
}

/// A button that shows or hides a section; its chevron says which.
fn disclosure(
    id: &'static str,
    label: &'static str,
    open: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    button(id, label, false, enabled)
        .aria_expanded(open)
        .flex()
        .items_center()
        .gap_1()
        .child(theme::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            12.,
            theme::muted(),
        ))
}

fn row(title: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> gpui::Div {
    let subtitle = subtitle.into();
    div()
        .border_1()
        .border_color(crate::theme::border())
        .rounded_md()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
        .when(!subtitle.is_empty(), |row| {
            row.child(
                div()
                    .text_sm()
                    .text_color(crate::theme::muted())
                    .child(subtitle),
            )
        })
}

/// A saved gateway: its name with its badges (shown ones only), then where it is.
fn gateway_row(
    name: String,
    badges: &[(&'static str, bool, bool)],
    place: String,
    dimmed: bool,
) -> gpui::Div {
    div()
        .border_1()
        .border_color(crate::theme::border())
        .rounded_md()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .when(dimmed, |row| row.text_color(crate::theme::muted()))
                        .child(name),
                )
                .children(
                    badges
                        .iter()
                        .filter(|(_, shown, _)| *shown)
                        .map(|&(label, _, warning)| gateway_badge(label, warning)),
                ),
        )
        .when(!place.is_empty(), |row| {
            row.child(
                div()
                    .text_sm()
                    .text_color(if dimmed {
                        crate::theme::faint()
                    } else {
                        crate::theme::muted()
                    })
                    .child(place),
            )
        })
}

fn gateway_badge(label: impl Into<SharedString>, warning: bool) -> gpui::Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(4.))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .bg(if warning {
            theme::warning_soft()
        } else {
            theme::accent_soft()
        })
        .text_color(if warning {
            theme::warning()
        } else {
            theme::accent()
        })
        .child(label.into())
}

/// What the last test of a P2P gateway found.
fn probe_line(probe: &Probe) -> AnyElement {
    let color = match probe {
        Probe::Testing => theme::muted(),
        Probe::Reachable(_) => theme::success(),
        Probe::Failed(_) => theme::danger(),
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .text_sm()
        .text_color(color)
        .when(*probe == Probe::Testing, |line| {
            line.child(theme::spinner(12., color))
        })
        .child(probe.text())
        .into_any_element()
}

/// Picks the preferred QR image representation (PNG, then JPEG, then TIFF-only) from a GPUI
/// `ClipboardItem`'s image entries (non-macOS dev builds & tests), enforcing `MAX_IMAGE_BYTES`
/// immediately before inspecting or copying byte payloads.
#[cfg(not(all(target_os = "macos", not(test))))]
fn pick_clipboard_image_from_entries(clipboard: Option<&ClipboardItem>) -> ClipboardImagePick {
    let Some(clipboard) = clipboard else {
        return ClipboardImagePick::None;
    };
    let candidates: Vec<(ClipboardImageKind, ClipboardImageBytes<'_>)> = clipboard
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            ClipboardEntry::Image(image) => {
                let kind = match image.format {
                    gpui::ImageFormat::Png => ClipboardImageKind::Png,
                    gpui::ImageFormat::Jpeg => ClipboardImageKind::Jpeg,
                    gpui::ImageFormat::Tiff => ClipboardImageKind::Tiff,
                    _ => ClipboardImageKind::OtherUnsupported,
                };
                let payload = if image.bytes.len() > MAX_IMAGE_BYTES {
                    ClipboardImageBytes::TooLarge
                } else {
                    ClipboardImageBytes::Bytes(&image.bytes)
                };
                Some((kind, payload))
            }
            _ => None,
        })
        .collect();
    select_clipboard_image(&candidates)
}

/// Converts a GPUI `ClipboardItem` into [`P2pPasteboardPayload`] for non-macOS builds and tests
/// using the exact same priority order as the native macOS `pasteboard.rs` reader.
#[cfg(not(all(target_os = "macos", not(test))))]
fn read_gpui_clipboard_for_p2p(clipboard: Option<ClipboardItem>) -> P2pPasteboardPayload {
    let Some(clipboard) = clipboard else {
        return P2pPasteboardPayload::Empty;
    };
    if let Some(paths) = clipboard.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(files) if !files.paths().is_empty() => {
            Some(files.paths().to_vec())
        }
        _ => None,
    }) {
        return P2pPasteboardPayload::Files(paths);
    }

    let text_state = match clipboard.text() {
        Some(raw) if raw.len() > MAX_CLIPBOARD_TEXT_BYTES => BoundedPasteboardText::TooLarge,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                BoundedPasteboardText::None
            } else {
                let trimmed_owned = trimmed.to_owned();
                if pairing::read_pairing_input(&trimmed_owned).is_some_and(|res| res.is_ok()) {
                    return P2pPasteboardPayload::Text(trimmed_owned);
                }
                BoundedPasteboardText::Text(trimmed_owned)
            }
        }
        None => BoundedPasteboardText::None,
    };

    match pick_clipboard_image_from_entries(Some(&clipboard)) {
        ClipboardImagePick::None => match text_state {
            BoundedPasteboardText::Text(text) => P2pPasteboardPayload::Text(text),
            BoundedPasteboardText::TooLarge => P2pPasteboardPayload::TextTooLarge,
            BoundedPasteboardText::None => P2pPasteboardPayload::Empty,
        },
        pick => P2pPasteboardPayload::Image(pick),
    }
}

/// One fact about an invite or a pairing: what it is, then its value.
fn invite_fact(label: &'static str, value: String, code: bool) -> gpui::Div {
    div()
        .flex()
        .gap_2()
        .text_sm()
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_color(theme::muted())
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .when(code, |text| text.font_family(theme::FONT_MONO))
                .child(value),
        )
}

/// What a valid invite says, before anything leaves this Mac (D3).
fn invite_preview(preview: &P2pInvitePreview, source: PairingSource) -> gpui::Div {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    div()
        .border_1()
        .border_color(theme::border())
        .rounded_md()
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_2()
        .when(source.is_external_link(), |card| {
            card.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(theme::warning_soft())
                    .text_sm()
                    .text_color(theme::warning())
                    .child(theme::icon("triangle-alert", 13., theme::warning()))
                    .child(pairing::EXTERNAL_LINK_BANNER),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child("Server key fingerprint"),
                        )
                        .child(
                            div()
                                .font_family(theme::FONT_MONO)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(preview.server_fingerprint.clone()),
                        ),
                )
                .child(gateway_badge(
                    pairing::network(preview.bootstrap.as_deref()),
                    preview.bootstrap.is_some(),
                )),
        )
        .when_some(preview.name_hint.clone(), |card, hint| {
            card.child(invite_fact(
                "Name hint",
                format!("{hint} (unverified)"),
                false,
            ))
        })
        .child(invite_fact("Invite", preview.invite_id.clone(), true))
        .child(invite_fact(
            "Expires",
            format!(
                "{} · {}",
                pairing::expiry(preview.expires_at, now),
                pairing::CLOCK_SKEW_ADVICE
            ),
            false,
        ))
        .when_some(
            preview.bootstrap.as_ref().map(|nodes| nodes.join(", ")),
            |card, nodes| card.child(invite_fact("Bootstrap", nodes, true)),
        )
        .when(preview.likely_expired, |card| {
            card.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_sm()
                    .text_color(theme::warning())
                    .child(theme::icon("triangle-alert", 13., theme::warning()))
                    .child(pairing::EXPIRED_INVITE_WARNING),
            )
        })
        .child(
            div()
                .pt_1()
                .border_t_1()
                .border_color(theme::border())
                .text_xs()
                .text_color(theme::muted())
                .child(pairing::PERSISTENT_OWNER_ACCESS_NOTICE),
        )
}

/// Pairing under way.
fn pairing_progress(stage: Option<P2pRedeemStage>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(theme::surface_alt())
        .child(theme::spinner(14., theme::accent()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(pairing::stage(stage)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::muted())
                        .child("Encrypted end to end with Noise over HyperDHT."),
                ),
        )
}

enum EditorKind {
    ReadOnly(String),
    CreateProfile,
    Rename { id: String },
    Describe { id: String },
    Soul { id: String, base: String },
    AddKey,
    ConfirmModel { model: String, provider: String },
}

struct Editor {
    kind: EditorKind,
    title: String,
    inputs: Vec<Entity<Composer>>,
}

impl Editor {
    fn new(kind: EditorKind, title: &str, value: &str, cx: &mut App) -> Self {
        Self {
            kind,
            title: title.to_owned(),
            inputs: vec![field(title, value, cx)],
        }
    }
}

/// A pairing the server may have finished: the gateway is saved, marked pending.
struct Pending {
    id: String,
    name: String,
    message: String,
}

struct GatewayForm {
    form_id: u64,
    id: Option<String>,
    mode: Mode,
    /// The gateway as saved, when editing one.
    saved: Option<GatewayConfig>,
    name: Entity<Composer>,
    operator: Entity<Composer>,
    // Direct: the address, and under Advanced the scheme and the API path (connection spec).
    address: Entity<Composer>,
    api_path: Entity<Composer>,
    direct_path: address::DirectFormPath,
    /// The user's own choice of `wss`; `None` follows the address.
    secure: Option<bool>,
    advanced: bool,
    local: bool,
    // SSH, unchanged.
    endpoint: Entity<Composer>,
    host: Entity<Composer>,
    user: Entity<Composer>,
    port: Entity<Composer>,
    key: Entity<Composer>,
    remote_port: Entity<Composer>,
    kind: String,
    credential: gateways::Credential,
    has_token: bool,
    auth_username: Entity<Composer>,
    password: Option<Zeroizing<String>>,
    re_sign_in: bool,
    // P2P.
    p2p_focus: FocusHandle,
    invite: Entity<Composer>,
    last_invite_revision: u64,
    /// True whenever `parsed` holds a valid invite loaded independently of `invite`'s text field
    /// (ExternalLink, Image, Camera, or Manual installed via Replace / kept while a replacement
    /// banner is open), so clicks or stray field events never erase the loaded confirmation.
    invite_loaded_independently: bool,
    parsed: Option<Result<P2pPairingInput, String>>,
    source: PairingSource,
    make_active: bool,
    make_active_touched: bool,
    multi_qr_choices: Vec<P2pPairingInput>,
    multi_qr_source: PairingSource,
    pending_replacement: Option<(P2pPairingInput, PairingSource)>,
    image_decode: ActiveImageDecode,
    image_error: Option<String>,
    camera_session: Option<u64>,
    camera_denied: bool,
    _camera_task: Option<gpui::Task<()>>,
    /// The name the invite suggested, kept until another is typed.
    hinted_name: Option<String>,
    /// True once the user has typed or deliberately cleared Server name (D8).
    name_edited: bool,
    last_name_revision: u64,
    operator_edited: bool,
    last_operator_revision: u64,
    pending: Option<Pending>,
    _observers: Vec<Subscription>,
}

impl Drop for GatewayForm {
    fn drop(&mut self) {
        self.cancel_active_image_decode();
        if let Some(session_id) = self.camera_session.take() {
            crate::p2p::camera::stop_session(session_id);
        }
    }
}

impl GatewayForm {
    fn set_field_silently(field: &Entity<Composer>, last_rev: &mut u64, value: String, cx: &mut Context<Settings>) {
        if field.read(cx).content != value {
            field.update(cx, |editor, cx| editor.restore_draft(value, cx));
        }
        *last_rev = field.read(cx).content_revision;
    }

    fn set_name_silently(&mut self, value: String, cx: &mut Context<Settings>) {
        Self::set_field_silently(&self.name.clone(), &mut self.last_name_revision, value, cx);
    }

    fn set_operator_silently(&mut self, value: String, cx: &mut Context<Settings>) {
        Self::set_field_silently(&self.operator.clone(), &mut self.last_operator_revision, value, cx);
    }

    fn clear_invite_field_silently(&mut self, cx: &mut Context<Settings>) {
        Self::set_field_silently(&self.invite.clone(), &mut self.last_invite_revision, String::new(), cx);
    }

    fn identity_hint(&self, cx: &App) -> Option<&'static str> {
        pairing::validate_gateway_identity(&self.name.read(cx).content, &self.operator.read(cx).content)
    }

    fn reset_invite_state(&mut self, cx: &mut Context<Settings>) {
        self.parsed = None;
        self.source = PairingSource::Manual;
        self.invite_loaded_independently = false;
        self.pending_replacement = None;
        self.multi_qr_choices.clear();
        self.image_error = None;
        self.camera_denied = false;
        self.clear_invite_field_silently(cx);
    }

    fn cancel_button(enabled: bool, cx: &mut Context<Settings>) -> gpui::Stateful<gpui::Div> {
        button("cancel-gateway", "Cancel", false, enabled).when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| {
                this.invalidate_secret_prompt();
                this.gateway_form = None;
                this.status.clear();
                cx.notify();
            }))
        })
    }

    fn save_actions(enabled: bool, can_save: bool, cx: &mut Context<Settings>) -> gpui::Div {
        let cancel = Self::cancel_button(enabled, cx);
        let save = button("save-gateway", "Save gateway", true, can_save).when(can_save, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.save_gateway(cx)))
        });
        div().flex().gap_2().child(cancel).child(save)
    }

    fn identity_fields(&self, identity_hint: Option<&str>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(labeled("Server name", self.name.clone()))
                    .child(labeled("Operator name", self.operator.clone())),
            )
            .when_some(identity_hint, |box_div, hint| {
                box_div.child(div().text_xs().text_color(theme::muted()).child(hint.to_owned()))
            })
    }

    fn pause_toggle_row(
        saved: &GatewayConfig,
        enabled: bool,
        cx: &mut Context<Settings>,
    ) -> gpui::Div {
        let pause_id = saved.id.clone();
        let paused = saved.paused;
        let toggle = button(
            "pause-gateway-toggle",
            if paused { "Paused ✓" } else { "Pause connection" },
            paused,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.set_gateway_paused(pause_id.clone(), !paused, cx)
            }))
        });
        row(
            "Pause connection",
            "Disconnects this gateway and skips auto-reconnect. Cached chats stay readable.",
        )
        .child(div().flex().child(toggle))
    }

    /// Cancels any in-flight QR image decode owned by this form, bumps its generation, and
    /// returns the cancelled request's cancel token (if one was active) so a user-initiated
    /// replacement can exclude its own cancelled slot from the draining-worker gate.
    fn cancel_active_image_decode_returning_token(&mut self) -> Option<Arc<AtomicBool>> {
        self.image_decode.cancel_returning_token()
    }

    /// Cancels any in-flight QR image decode owned by this form and bumps its generation.
    fn cancel_active_image_decode(&mut self) -> bool {
        self.image_decode.cancel()
    }

    fn has_unsaved_connection_input(&self, cx: &App) -> bool {
        self.mode != Mode::P2p
            && (!self.name.read(cx).content.trim().is_empty()
                || !self.address.read(cx).content.trim().is_empty()
                || !self.endpoint.read(cx).content.trim().is_empty()
                || !self.host.read(cx).content.trim().is_empty()
                || !matches!(self.credential, gateways::Credential::Keep)
                || self.password.is_some())
    }

    /// A new gateway opens on P2P; a saved one on its own kind.
    fn new(
        form_id: u64,
        config: Option<&GatewayConfig>,
        default_operator: &str,
        cx: &mut Context<Settings>,
    ) -> Self {
        let text = |get: fn(&GatewayConfig) -> &str| config.map(get).unwrap_or_default();
        let port = config
            .and_then(|c| c.ssh_port)
            .map(|p| p.to_string())
            .unwrap_or_default();
        let remote_port = config
            .and_then(|c| c.ssh_remote_port)
            .map(|p| p.to_string())
            .unwrap_or_default();
        let mode = config.map_or(Mode::P2p, Mode::of);
        let direct = config
            .filter(|_| mode == Mode::Direct)
            .map(|config| address::parse(&config.endpoint));
        let (typed, path, secure) = match direct {
            Some(Ok(parsed)) => {
                let secure = parsed.saved_secure_override();
                (parsed.host_port, parsed.path, secure)
            }
            // Shown as saved: saving again says what is wrong with it.
            Some(Err(_)) => (
                text(|c| &c.endpoint).to_owned(),
                address::DEFAULT_PATH.to_owned(),
                None,
            ),
            None => (String::new(), address::DEFAULT_PATH.to_owned(), None),
        };
        let advanced = secure.is_some() || path != address::DEFAULT_PATH;
        let name_field = field("e.g. Home Mac", text(|c| &c.name), cx);
        let last_name_revision = name_field.read(cx).content_revision;
        let host_field = field("home.example.com", &typed, cx);
        let api_path = field(address::DEFAULT_PATH, &path, cx);
        let ssh_host_field = field(
            "Hostname or SSH alias",
            text(|c| c.ssh_host.as_deref().unwrap_or_default()),
            cx,
        );
        let initial_operator = config
            .map(|c| c.operator_name.as_str())
            .unwrap_or(default_operator);
        let operator = field("Your name", initial_operator, cx);
        let last_operator_revision = operator.read(cx).content_revision;
        let invite = field("hermes-p2p-v1:…", "", cx);
        invite.update(cx, |editor, _| editor.sensitive = true);
        let auth_username = field("Username", text(|c| c.auth_username.as_deref().unwrap_or_default()), cx);
        let observers = vec![
            cx.observe(&invite, |this, invite, cx| this.invite_changed(invite, cx)),
            cx.observe(&auth_username, |_, _, cx| cx.notify()),
            cx.observe(&name_field, |this, name_field, cx| {
                let rev = name_field.read(cx).content_revision;
                if let Some(form) = &mut this.gateway_form
                    && rev != form.last_name_revision
                {
                    form.last_name_revision = rev;
                    form.name_edited = true;
                }
                cx.notify();
            }),
            cx.observe(&host_field, |this, host_field, cx| {
                let raw = host_field.read(cx).content.clone();
                if let Some(form) = &mut this.gateway_form {
                    if let Some(synced) =
                        form.direct_path.on_address_changed(&raw).map(str::to_owned)
                    {
                        let api_path = form.api_path.clone();
                        api_path.update(cx, |editor, cx| editor.restore_draft(synced, cx));
                    }
                    if form.saved.is_none() && form.mode == Mode::Direct && !form.name_edited {
                        let suggested = address::suggested_server_name(&raw).unwrap_or_default();
                        form.set_name_silently(suggested, cx);
                    }
                }
                cx.notify();
            }),
            cx.observe(&ssh_host_field, |this, ssh_host_field, cx| {
                let raw = ssh_host_field.read(cx).content.clone();
                if let Some(form) = &mut this.gateway_form
                    && form.saved.is_none()
                    && form.mode == Mode::Ssh
                    && !form.name_edited
                {
                    form.set_name_silently(raw.trim().to_owned(), cx);
                }
                cx.notify();
            }),
            cx.observe(&api_path, |this, api_path, cx| {
                let raw = api_path.read(cx).content.clone();
                if let Some(form) = &mut this.gateway_form {
                    form.direct_path.on_api_path_edited(&raw);
                }
                cx.notify();
            }),
            cx.observe(&operator, |this, operator, cx| {
                let rev = operator.read(cx).content_revision;
                if let Some(form) = &mut this.gateway_form
                    && rev != form.last_operator_revision
                {
                    form.last_operator_revision = rev;
                    form.operator_edited = true;
                }
                cx.notify();
            }),
        ];
        Self {
            form_id,
            id: config.map(|c| c.id.clone()),
            mode,
            saved: config.cloned(),
            name: name_field,
            operator,
            address: host_field,
            api_path,
            direct_path: address::DirectFormPath::new(path),
            secure,
            advanced,
            local: config.is_some_and(|c| c.runs_on_this_mac),
            endpoint: field("ws:// or wss://", text(|c| &c.endpoint), cx),
            host: ssh_host_field,
            user: field(
                "SSH config default",
                text(|c| c.ssh_user.as_deref().unwrap_or_default()),
                cx,
            ),
            port: field("SSH config default", &port, cx),
            key: field(
                "SSH agent or IdentityFile",
                text(|c| c.ssh_key_path.as_deref().unwrap_or_default()),
                cx,
            ),
            remote_port: field("8642", &remote_port, cx),
            kind: config.map_or_else(|| CREDENTIAL_PASSWORD.into(), |c| c.credential_kind.clone()),
            credential: gateways::Credential::Keep,
            has_token: config.is_some_and(|c| c.has_auth_token),
            auth_username,
            password: None,
            re_sign_in: false,
            p2p_focus: cx.focus_handle(),
            invite,
            last_invite_revision: 0,
            invite_loaded_independently: false,
            parsed: None,
            source: PairingSource::Manual,
            make_active: true,
            make_active_touched: false,
            multi_qr_choices: Vec::new(),
            multi_qr_source: PairingSource::Image,
            pending_replacement: None,
            image_decode: ActiveImageDecode::new(),
            image_error: None,
            camera_session: None,
            camera_denied: false,
            _camera_task: None,
            hinted_name: None,
            name_edited: config.is_some(),
            last_name_revision,
            operator_edited: config.is_some(),
            last_operator_revision,
            pending: None,
            _observers: observers,
        }
    }

    /// The URL the Direct tab saves and whether it is `wss`; `None` while there is no host.
    fn direct_target(&self, cx: &App) -> Result<Option<(bool, String)>, address::AddressError> {
        self.direct_path
            .resolve(&self.address.read(cx).content, self.secure)
    }

    fn draft(&mut self, cx: &App) -> Result<gateways::Draft, String> {
        let text = |field: &Entity<Composer>| field.read(cx).content.clone();
        let endpoint = match self.mode {
            Mode::P2p => String::new(),
            Mode::Ssh => text(&self.endpoint),
            Mode::Direct => match self.direct_target(cx) {
                Ok(Some((_, url))) => url,
                Ok(None) => return Err("Enter the gateway’s address.".into()),
                // Saved as typed: the core says what is wrong with it, as before.
                Err(address::AddressError::Scheme(_)) => text(&self.address).trim().to_owned(),
                Err(address::AddressError::UserInfo) => return Err(USER_INFO.into()),
            },
        };
        Ok(gateways::Draft {
            id: self.id.clone(),
            mode: self.mode,
            name: text(&self.name),
            operator: text(&self.operator),
            endpoint,
            host: text(&self.host),
            user: text(&self.user),
            port: text(&self.port),
            key: text(&self.key),
            remote_port: text(&self.remote_port),
            credential_kind: gateway_auth::effective_credential_kind(&self.kind, self.mode == Mode::Ssh).to_owned(),
            credential: self.credential.clone(),
            local: self.local,
        })
    }

    /// Three equal tabs, P2P first, then what the chosen one needs.
    fn render(
        &self,
        enabled: bool,
        stage: Option<Option<P2pRedeemStage>>,
        auth_busy: Option<bool>,
        has_other_gateways: bool,
        gateways_loaded: bool,
        cx: &mut Context<Settings>,
    ) -> AnyElement {
        let editing = self.saved.is_some();
        let enabled = enabled && stage.is_none() && auth_busy.is_none();
        let tabs = Mode::ALL.map(|mode| {
            // A paired gateway stays P2P, and pairing always makes a new gateway.
            let open = enabled && (!editing || (mode == Mode::P2p) == (self.mode == Mode::P2p));
            button(
                ("gateway-mode", mode as usize),
                mode.label(),
                self.mode == mode,
                open,
            )
            .flex_1()
            .flex()
            .justify_center()
            .when(open && self.mode != mode, |tab| {
                tab.on_click(cx.listener(move |this, _, _, cx| {
                    if mode != Mode::P2p {
                        this.stop_camera();
                    }
                    if let Some(form) = &mut this.gateway_form {
                        if mode != Mode::P2p {
                            form.cancel_active_image_decode();
                        }
                        form.mode = mode;
                        if mode != Mode::Direct {
                            form.password = None;
                            form.re_sign_in = false;
                        }
                        if form.saved.is_none() && !form.name_edited {
                            let suggested = match mode {
                                Mode::Direct => {
                                    address::suggested_server_name(&form.address.read(cx).content)
                                        .unwrap_or_default()
                                }
                                Mode::Ssh => form.host.read(cx).content.trim().to_owned(),
                                Mode::P2p => form.hinted_name.clone().unwrap_or_default(),
                            };
                            form.set_name_silently(suggested, cx);
                        }
                        if mode == Mode::P2p && form.saved.is_none() {
                            this.pending_p2p_focus = true;
                        }
                        cx.notify();
                    }
                }))
            })
        });
        let replacement_banner = self.pending_replacement.as_ref().map(|(candidate, source)| {
            let label = match &candidate.preview.name_hint {
                Some(hint) => format!(
                    "Server key {} · {} (unverified)",
                    candidate.preview.server_fingerprint, hint
                ),
                None => format!("Server key {}", candidate.preview.server_fingerprint),
            };
            let source_note = if source.is_external_link() {
                "Another pairing link was opened while this form is open."
            } else {
                "Another pairing invite was loaded while this invite is ready."
            };
            div()
                .border_1()
                .border_color(theme::warning())
                .bg(theme::warning_soft())
                .rounded_md()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::warning())
                        .child(theme::icon("triangle-alert", 13., theme::warning()))
                        .child(source_note),
                )
                .child(
                    div()
                        .font_family(theme::FONT_MONO)
                        .text_xs()
                        .text_color(theme::text())
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button("keep-current-invite", "Keep current", false, enabled).when(
                            enabled,
                            |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = &mut this.gateway_form {
                                        form.pending_replacement = None;
                                    }
                                    if this.has_visible_p2p_add_form() {
                                        this.pending_p2p_focus = true;
                                    }
                                    cx.notify();
                                }))
                            },
                        ))
                        .child(
                            button("replace-current-invite", "Replace", true, enabled).when(
                                enabled,
                                |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        let next = this
                                            .gateway_form
                                            .as_mut()
                                            .and_then(|form| form.pending_replacement.take());
                                        let Some((parsed, src)) = next else {
                                            return;
                                        };
                                        if this
                                            .gateway_form
                                            .as_ref()
                                            .is_some_and(|form| form.saved.is_some())
                                        {
                                            this.gateway_form = Some(this.new_gateway_form(None, cx));
                                        }
                                        this.apply_loaded_p2p_input(parsed, src, cx);
                                        cx.notify();
                                    }))
                                },
                            ),
                        ),
                )
        });
        let body = match (self.mode, &self.saved) {
            (Mode::P2p, Some(saved)) => self.p2p_identity(saved, enabled, cx),
            (Mode::P2p, None) => {
                self.p2p_invite(enabled, stage, has_other_gateways, gateways_loaded, cx)
            }
            (Mode::Direct | Mode::Ssh, _) => self.connection(enabled, auth_busy, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(720.))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .p(px(2.))
                    .rounded_md()
                    .bg(theme::surface_alt())
                    .children(tabs),
            )
            .children(replacement_banner)
            .child(body)
            .into_any_element()
    }

    /// Pairing with an invite code, link, QR screenshot, or camera: validate locally, review
    /// confirmation, then pair explicitly (D3 / D9).
    fn p2p_invite(
        &self,
        enabled: bool,
        stage: Option<Option<P2pRedeemStage>>,
        has_other_gateways: bool,
        gateways_loaded: bool,
        cx: &mut Context<Settings>,
    ) -> AnyElement {
        if let Some(pending) = &self.pending {
            return self.p2p_pending(pending, cx);
        }
        let identity_hint = self.identity_hint(cx);
        let valid = matches!(self.parsed, Some(Ok(_)));
        let scanning_image = self.image_decode.is_active();
        let import_enabled = enabled && !scanning_image;
        let can_pair = import_enabled && valid && identity_hint.is_none() && gateways_loaded;
        let effective_make_active =
            gateways_loaded && (!has_other_gateways || self.make_active);
        let paste =
            icon_label_button("paste-invite", "clipboard-paste", "Paste", enabled).when(
                enabled,
                |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.p2p_paste_from_clipboard(cx);
                    }))
                },
            );
        let camera_open = self.camera_session.is_some();
        let scan_qr = if camera_open {
            button("scan-qr", "Stop Camera", true, enabled)
                .aria_label("Stop camera QR scanner")
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.stop_camera();
                        if this.has_visible_p2p_add_form() {
                            this.pending_p2p_focus = true;
                        }
                        cx.notify();
                    }))
                })
        } else {
            button("scan-qr", "Scan QR", false, import_enabled)
                .aria_label("Scan invite QR code")
                .when(import_enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.p2p_start_camera(cx);
                    }))
                })
        };
        let choose_image =
            icon_label_button("choose-qr-image", "image", "Choose Image…", enabled).when(
                enabled,
                |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.p2p_choose_image(cx);
                    }))
                },
            );
        let cancel = Self::cancel_button(enabled, cx);
        let pair_label = if effective_make_active {
            "Pair and connect"
        } else {
            "Pair"
        };
        let pair = button("pair-gateway", pair_label, true, can_pair).when(can_pair, |b| {
            b.on_click(cx.listener(|this, _, _, cx| this.pair(cx)))
        });
        let problem = self.image_error.clone().or_else(|| match &self.parsed {
            Some(Err(error)) => Some(error.clone()),
            _ => None,
        });
        let loaded_without_field_text = valid
            && (self.invite_loaded_independently
                || self.source != PairingSource::Manual
                || self.invite.read(cx).content.is_empty());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let multi_picker = (!self.multi_qr_choices.is_empty()).then(|| {
            let items: Vec<_> = self
                .multi_qr_choices
                .iter()
                .enumerate()
                .map(|(idx, cand)| {
                    let title = match &cand.preview.name_hint {
                        Some(hint) => format!(
                            "{} · {} (unverified)",
                            cand.preview.server_fingerprint, hint
                        ),
                        None => cand.preview.server_fingerprint.clone(),
                    };
                    let subtitle = format!(
                        "Invite {} · {}",
                        cand.preview.invite_id,
                        pairing::expiry(cand.preview.expires_at, now)
                    );
                    div()
                        .id(("multi-qr-choice", idx))
                        .role(gpui::Role::Button)
                        .aria_label(format!("Select invite {title}"))
                        .border_1()
                        .border_color(theme::border())
                        .rounded_md()
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .when(import_enabled, |item| {
                            item.focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                                .cursor_pointer()
                                .hover(|item| item.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let chosen = this.gateway_form.as_mut().and_then(|form| {
                                        if idx < form.multi_qr_choices.len() {
                                            let picked = form.multi_qr_choices.remove(idx);
                                            let src = form.multi_qr_source;
                                            form.multi_qr_choices.clear();
                                            Some((picked, src))
                                        } else {
                                            None
                                        }
                                    });
                                    if let Some((parsed, src)) = chosen {
                                        this.apply_loaded_p2p_input(parsed, src, cx);
                                        cx.notify();
                                    }
                                }))
                        })
                        .child(
                            div()
                                .text_sm()
                                .font_family(theme::FONT_MONO)
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(div().text_xs().text_color(theme::muted()).child(subtitle))
                })
                .collect();
            div()
                .border_1()
                .border_color(theme::accent())
                .rounded_md()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Multiple invite QR codes found — select one"),
                        )
                        .child(
                            button("cancel-multi-qr", "Dismiss", false, import_enabled).when(
                                import_enabled,
                                |b| {
                                    b.on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(form) = &mut this.gateway_form {
                                            form.multi_qr_choices.clear();
                                        }
                                        if this.has_visible_p2p_add_form() {
                                            this.pending_p2p_focus = true;
                                        }
                                        cx.notify();
                                    }))
                                },
                            ),
                        ),
                )
                .children(items)
        });
        let make_active_switch = has_other_gateways.then(|| {
            let active = self.make_active;
            div()
                .id("p2p-make-active")
                .role(gpui::Role::Switch)
                .aria_label("Make active gateway")
                .aria_toggled(if active {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .when(import_enabled, |row| {
                    row.focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.border_2().border_color(theme::accent()))
                        .cursor_pointer()
                        .hover(|row| row.bg(theme::hover()))
                })
                .when(!import_enabled, |row| row.aria_description("Disabled"))
                .border_1()
                .border_color(theme::border())
                .rounded_md()
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Make active gateway"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::muted())
                                .child("Switch to this gateway and set it as default after pairing."),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(theme::muted())
                        .child(if active { "On" } else { "Off" })
                        .child(
                            div()
                                .w(px(32.))
                                .h(px(18.))
                                .p(px(2.))
                                .rounded_full()
                                .bg(if active {
                                    theme::accent()
                                } else {
                                    theme::muted()
                                })
                                .flex()
                                .items_center()
                                .when(active, |track| track.justify_end())
                                .child(div().size(px(14.)).rounded_full().bg(theme::surface())),
                        ),
                )
                .when(import_enabled, |row| {
                    row.on_click(cx.listener(|this, _, _, cx| {
                        if let Some(form) = &mut this.gateway_form {
                            form.make_active = !form.make_active;
                            form.make_active_touched = true;
                            cx.notify();
                        }
                    }))
                })
        });
        div()
            .id("p2p-pairing-form")
            .key_context("P2pPairingForm")
            .track_focus(&self.p2p_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if let Some(form) = &this.gateway_form
                        && !form.p2p_focus.contains_focused(window, cx)
                    {
                        window.focus(&form.p2p_focus, cx);
                    }
                }),
            )
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style
                    .rounded_md()
                    .bg(theme::accent_soft())
                    .border_1()
                    .border_color(theme::accent())
            })
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                this.p2p_dropped_files(files, cx);
            }))
            .capture_action(cx.listener(|this, _: &crate::composer::Paste, window, cx| {
                if !this.p2p_form_accepts_image_import() {
                    cx.stop_propagation();
                    return;
                }
                let (invite_focused, focused_other) = this
                    .gateway_form
                    .as_ref()
                    .map_or((false, None), |form| {
                        let app: &App = cx;
                        let invite = form.invite.read(app).focus_handle(app).is_focused(window);
                        let other = if form.name.read(app).focus_handle(app).is_focused(window) {
                            Some(form.name.clone())
                        } else if form.operator.read(app).focus_handle(app).is_focused(window) {
                            Some(form.operator.clone())
                        } else {
                            None
                        };
                        (invite, other)
                    });
                let target = decide_p2p_paste_target(
                    invite_focused,
                    focused_other.is_some(),
                    this.active_invite_key().is_some(),
                );
                match target {
                    P2pPasteTarget::OtherTextField => {
                        if let Some(field) = focused_other
                            && this.p2p_paste_text_into_field(&field, window, cx)
                        {
                            cx.stop_propagation();
                        }
                    }
                    P2pPasteTarget::InviteFieldText => {
                        let invite = this.gateway_form.as_ref().map(|f| f.invite.clone());
                        if let Some(invite) = invite
                            && this.p2p_paste_text_into_invite_field(&invite, window, cx)
                        {
                            cx.stop_propagation();
                        }
                    }
                    P2pPasteTarget::InviteFieldProtectedText => {
                        this.p2p_paste_text_only_protected(cx);
                        cx.stop_propagation();
                    }
                    P2pPasteTarget::FormImageOrText => {
                        // No text field is focused: let the action bubble to `.on_action` below so
                        // the P2P form handles the single-sequence file/image/text paste once.
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &crate::composer::Paste, _, cx| {
                let _ = this.p2p_paste_from_clipboard(cx);
            }))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().text_color(theme::muted()).child(
                "Run hermes-p2p [--instance NAME] invite on your Hermes server, then scan the QR \
                 with your camera, paste or drop a QR screenshot, choose an image, or paste the \
                 invite code. Works without Tailscale, a VPN, or open ports.",
            ))
            .child(self.identity_fields(identity_hint))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_sm()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().font_weight(FontWeight::MEDIUM).child("Invite code or QR"))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(scan_qr)
                                    .child(paste)
                                    .child(choose_image),
                            ),
                    )
                    .when(loaded_without_field_text, |field_box| {
                        field_box.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(theme::surface_alt())
                                .text_xs()
                                .text_color(theme::muted())
                                .child(self.source.loaded_badge())
                                .child(button("clear-loaded-invite", "Clear", false, import_enabled).when(
                                    import_enabled,
                                    |b| {
                                        b.on_click(cx.listener(|this, _, _, cx| {
                                            let has_other = !this.gateways.is_empty();
                                            let gateways_loaded = this.gateways_loaded;
                                            if let Some(form) = &mut this.gateway_form {
                                                form.reset_invite_state(cx);
                                                if gateways_loaded && !form.make_active_touched {
                                                    form.make_active = pairing::default_make_active(
                                                        PairingSource::Manual,
                                                        has_other,
                                                    );
                                                }
                                                Settings::sync_hinted_name(form, None, cx);
                                            }
                                            this.pending_p2p_focus = true;
                                            cx.notify();
                                        }))
                                    },
                                )),
                        )
                    })
                    .child(self.invite.clone())
                    .child(if scanning_image {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(theme::spinner(11., theme::accent()))
                            .child("Scanning image for QR code…")
                    } else if camera_open {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(theme::spinner(11., theme::accent()))
                            .child("Camera scanner open — point at a Hermes pairing QR code or press Esc to cancel.")
                    } else {
                        div().text_xs().text_color(theme::muted()).child(format!(
                            "{} Scan with your camera, paste (⌘V), or drop a PNG or JPEG QR \
                             screenshot here. Images and camera frames are decoded in memory only \
                             and never saved.",
                            gateway_auth::P2P_INVITE_HELP
                        ))
                    })
                    .children(
                        problem.map(|problem| div().text_color(theme::danger()).child(problem)),
                    )
                    .when(self.camera_denied, |field_box| {
                        field_box.child(div().flex().child(
                            button("open-camera-settings", "Open System Settings", false, enabled)
                                .when(enabled, |b| {
                                    b.on_click(cx.listener(|_, _, _, _| {
                                        crate::p2p::camera::open_camera_privacy_settings();
                                    }))
                                }),
                        ))
                    }),
            )
            .children(multi_picker)
            .children(match &self.parsed {
                Some(Ok(parsed)) => Some(invite_preview(&parsed.preview, self.source)),
                _ => None,
            })
            .children(make_active_switch)
            .children(stage.map(pairing_progress))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(cancel)
                    .child(pair)
                    .when(valid && identity_hint.is_some(), |actions| {
                        actions.child(
                            div()
                                .text_sm()
                                .text_color(theme::muted())
                                .child(identity_hint.unwrap_or_default()),
                        )
                    })
                    .when(valid && identity_hint.is_none() && !gateways_loaded, |actions| {
                        actions.child(
                            div()
                                .text_sm()
                                .text_color(theme::muted())
                                .child("Loading saved gateways…"),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The server took the invite but its answer was lost: the gateway is saved as pending, and
    /// connecting confirms it.
    fn p2p_pending(&self, pending: &Pending, cx: &mut Context<Settings>) -> AnyElement {
        let id = pending.id.clone();
        let done =
            button("pending-done", "Done", false, true).on_click(cx.listener(|this, _, _, cx| {
                this.gateway_form = None;
                cx.notify();
            }));
        let connect = button("pending-connect", "Connect", true, true).on_click(cx.listener(
            move |this, _, _, cx| {
                this.gateway_form = None;
                this.pending_focus_restore = None;
                cx.emit(Event::Connect(id.clone()));
                cx.notify();
            },
        ));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(theme::accent_soft())
                    .text_sm()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Pairing sent: waiting for the server to confirm"),
                    )
                    .child(pending.message.clone())
                    .child(div().text_color(theme::muted()).child(format!(
                        "Angelos saved “{}” with its device key in your Keychain. Connecting \
                         confirms the pairing; the Pending badge goes once the server lets this \
                         Mac in.",
                        pending.name
                    ))),
            )
            .child(div().flex().gap_2().child(done).child(connect))
            .into_any_element()
    }

    /// A paired gateway: who it is and who this Mac is to it. Only its names change here.
    fn p2p_identity(
        &self,
        saved: &GatewayConfig,
        enabled: bool,
        cx: &mut Context<Settings>,
    ) -> AnyElement {
        let key = saved.p2p_device_public_key.clone().unwrap_or_default();
        let has_key = !key.is_empty();
        let shown_key = if has_key {
            p2p_key_fingerprint(key.clone())
        } else {
            "Unknown".to_owned()
        };
        let server = saved
            .p2p_server_key
            .clone()
            .map(p2p_key_fingerprint)
            .unwrap_or_default();
        let copy = button("copy-device-key", "Copy key", false, has_key).when(has_key, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(key.clone()));
                this.status = "Copied this Mac’s device key.".into();
                this.error = false;
                cx.notify();
            }))
        });
        let diag_id = saved.id.clone();
        let copy_diagnostics = button("copy-p2p-diagnostics", "Copy diagnostics", false, enabled)
            .when(enabled, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    if this.requests.send(Request::P2pDiagnostics(diag_id.clone())).is_ok() {
                        this.status = "Copying P2P diagnostics…".into();
                        this.error = false;
                        cx.notify();
                    }
                }))
            });
        let share_debug_log = button("share-p2p-debug-log", "Share debug log", false, enabled)
            .when(enabled, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    let version = desktop_app_version();
                    if this.requests.send(Request::P2pDebugLog(version)).is_ok() {
                        this.status = "Preparing P2P debug log…".into();
                        this.error = false;
                        cx.notify();
                    }
                }))
            });
        let identity_hint = self.identity_hint(cx);
        let can_save = enabled && identity_hint.is_none();
        let label = saved
            .p2p_label
            .clone()
            .filter(|label| !label.trim().is_empty());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.identity_fields(identity_hint))
            .child(Self::pause_toggle_row(saved, enabled, cx))
            .child(
                row(
                    "P2P identity",
                    pairing::network(saved.p2p_bootstrap.as_deref()),
                )
                .child(invite_fact("Server key", server, true))
                .children(label.map(|label| invite_fact("Paired as", label, false)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(invite_fact("This Mac", shown_key, true))
                        .child(copy),
                )
                .child(div().flex().gap_2().child(copy_diagnostics).child(share_debug_log))
                .when(saved.p2p_pending, |row| {
                    row.child(div().text_sm().text_color(theme::warning()).child(
                        "Waiting for the server to confirm this pairing: it clears on the first \
                         connection.",
                    ))
                }),
            )
            .child(Self::save_actions(enabled, can_save, cx))
            .into_any_element()
    }

    fn action_btn(
        id: &'static str,
        label: &'static str,
        primary: bool,
        enabled: bool,
        on_click: impl Fn(&mut Settings, &mut Context<Settings>) + 'static,
        cx: &mut Context<Settings>,
    ) -> gpui::Stateful<gpui::Div> {
        button(id, label, primary, enabled)
            .when(enabled, |b| b.on_click(cx.listener(move |this, _, _, cx| on_click(this, cx))))
    }

    /// Direct and SSH: the form as before, with Direct password sign-in (D9).
    fn connection(&self, enabled: bool, auth_busy: Option<bool>, cx: &mut Context<Settings>) -> AnyElement {
        let (ssh, form_id) = (self.mode == Mode::Ssh, self.form_id);
        let effective_kind = gateway_auth::effective_credential_kind(&self.kind, ssh);
        let is_password = effective_kind == CREDENTIAL_PASSWORD;
        let saved_pw = self.saved.as_ref().is_some_and(|s| s.credential_is_password());
        let unreadable = self.saved.as_ref().and_then(|s| s.token_unreadable_reason.as_deref());
        let signed_in = is_password && saved_pw && self.has_token;
        let pw_unreadable = is_password && saved_pw && !self.has_token && unreadable.is_some();
        let show_pw_fields = is_password && ((!signed_in && !pw_unreadable) || self.re_sign_in);
        let picker: &[(&'static str, &'static str, &'static str)] = if ssh {
            &[("session-token", "Session token", CREDENTIAL_SESSION_TOKEN), ("ticket", "Ticket", CREDENTIAL_TICKET)]
        } else {
            &[
                ("password", "Password", CREDENTIAL_PASSWORD),
                ("session-token", "Session token", CREDENTIAL_SESSION_TOKEN),
                ("ticket", "Gateway ticket", CREDENTIAL_TICKET),
            ]
        };
        let kinds: Vec<_> = picker.iter().map(|&(id, label, kind)| {
            Self::action_btn(id, label, effective_kind == kind, enabled, move |this, cx| {
                if let Some(f) = &mut this.gateway_form
                    && gateway_auth::effective_credential_kind(&f.kind, f.mode == Mode::Ssh) != kind
                {
                    f.kind = kind.into();
                    if kind != CREDENTIAL_PASSWORD { (f.password, f.re_sign_in) = (None, false); }
                    cx.notify();
                }
            }, cx)
        }).collect();
        let identity_hint = self.identity_hint(cx);
        let can_save = enabled && identity_hint.is_none();
        let pause_row = self.saved.as_ref().map(|saved| Self::pause_toggle_row(saved, enabled, cx));
        let place = if ssh { self.ssh_fields() } else { self.direct_fields(enabled, cx) };
        let has_raw_token = self.has_token && !saved_pw;
        let token_state = match &self.credential {
            gateways::Credential::Replace(_) => Some("Replacement entered"),
            gateways::Credential::Clear => Some("Will be cleared on save"),
            gateways::Credential::Keep if has_raw_token => Some("Saved"),
            gateways::Credential::Keep => None,
        };
        let subtitle: &str = if is_password { gateway_auth::PASSWORD_HELP }
            else if !ssh && effective_kind == CREDENTIAL_TICKET { gateway_auth::TICKET_HELP }
            else if !ssh { gateway_auth::SESSION_TOKEN_HELP }
            else { token_state.unwrap_or("Optional") };
        let mut cred_row = row("Gateway credential", subtitle)
            .child(div().flex().flex_wrap().gap_2().children(kinds))
            .children(unreadable.filter(|_| !saved_pw && !is_password).map(|r| div().text_xs().text_color(theme::danger()).child(r.to_owned())));
        if (signed_in || pw_unreadable) && !self.re_sign_in {
            let again = Self::action_btn("sign-in-again", "Sign in again", false, enabled, |this, cx| {
                if let Some(f) = &mut this.gateway_form {
                    (f.re_sign_in, f.password) = (true, None);
                    if f.auth_username.read(cx).content.trim().is_empty()
                        && let Some(u) = f.saved.as_ref().and_then(|s| s.auth_username.clone())
                    {
                        f.auth_username.update(cx, |ed, cx| ed.restore_draft(u, cx));
                    }
                    cx.notify();
                }
            }, cx);
            let mut status_row = div().flex().flex_wrap().items_center().gap_2().pt_1();
            if signed_in {
                let user_label = self.saved.as_ref().and_then(|s| s.auth_username.as_deref())
                    .map(str::trim).filter(|u| !u.is_empty())
                    .map_or_else(|| "Signed in".to_owned(), |u| format!("Signed in as {u}"));
                let gw_id = self.id.clone().unwrap_or_default();
                let sign_out = Self::action_btn("sign-out", "Sign out", false, enabled, move |this, cx| {
                    if let Some(f) = &mut this.gateway_form { f.password = None; }
                    this.start_password_auth(false, AuthWork::SignOut(gw_id.clone()), cx);
                }, cx);
                status_row = status_row
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(user_label))
                    .child(sign_out);
            } else {
                status_row = status_row
                    .child(div().text_xs().text_color(theme::danger()).child("Saved sign-in can't be read right now."));
            }
            cred_row = cred_row.child(status_row.child(again));
        } else if is_password {
            let has_pw = self.password.is_some();
            let pw_btn = Self::action_btn(
                "enter-password", if has_pw { "Change password…" } else { "Enter password…" }, false, enabled,
                move |this, cx| this.read_secret(
                    "Gateway password",
                    "Enter the password for this gateway. Your password isn't stored on this device.".into(),
                    true, Some(form_id),
                    |this, v, _| { if let Some(f) = &mut this.gateway_form { f.password = Some(v); } }, cx,
                ), cx,
            );
            cred_row = cred_row.child(labeled("Username", self.auth_username.clone())).child(
                div().flex().flex_wrap().items_center().gap_2().child(pw_btn)
                    .when(has_pw, |r| r
                        .child(div().text_xs().text_color(theme::muted()).child("Password entered"))
                        .child(Self::action_btn("clear-password", "Clear", false, enabled, |this, cx| {
                            if let Some(f) = &mut this.gateway_form { f.password = None; cx.notify(); }
                        }, cx)))
                    .when((signed_in || pw_unreadable) && self.re_sign_in, |r| r
                        .child(Self::action_btn("keep-sign-in", "Keep current sign-in", false, enabled, |this, cx| {
                            if let Some(f) = &mut this.gateway_form { (f.re_sign_in, f.password) = (false, None); cx.notify(); }
                        }, cx))),
            );
        } else {
            let token = Self::action_btn("enter-token", "Enter credential…", false, enabled, move |this, cx| {
                this.read_secret(
                    "Gateway credential", "Enter the credential for this gateway.".into(), false, Some(form_id),
                    |this, v, _| { if let Some(f) = &mut this.gateway_form { f.credential = gateways::Credential::Replace(v); } }, cx,
                );
            }, cx);
            let clear = Self::action_btn("clear-token", "Clear on save", false, enabled, |this, cx| {
                if let Some(f) = &mut this.gateway_form { f.credential = gateways::Credential::Clear; cx.notify(); }
            }, cx);
            cred_row = cred_row.child(
                div().flex().flex_wrap().items_center().gap_2().child(token)
                    .when(has_raw_token || matches!(self.credential, gateways::Credential::Replace(_)), |a| a.child(clear))
                    .when(!ssh, |a| a.children(token_state.map(|s| div().text_xs().text_color(theme::muted()).child(s)))),
            );
        }
        let progress = auth_busy.map(|signing_in| {
            div().flex().items_center().gap_2().text_sm().text_color(theme::muted())
                .child(theme::spinner(13., theme::accent()))
                .child(if signing_in { "Signing in…" } else { "Signing out…" })
        });
        let actions = if show_pw_fields {
            let can_sign_in = enabled && gateway_auth::can_submit_password_sign_in(
                &self.name.read(cx).content, &self.operator.read(cx).content,
                &self.auth_username.read(cx).content, self.password.as_deref().map(String::as_str),
            );
            let label = if self.saved.is_some() { "Sign in & Save" } else { "Sign in & Add" };
            div().flex().gap_2().child(Self::cancel_button(enabled, cx))
                .child(Self::action_btn("sign-in-gateway", label, true, can_sign_in, |this, cx| this.sign_in_gateway(cx), cx))
        } else {
            Self::save_actions(enabled, can_save, cx)
        };
        div().flex().flex_col().gap_3()
            .child(self.identity_fields(identity_hint))
            .child(place).children(pause_row).child(cred_row).children(progress).child(actions)
            .into_any_element()
    }

    /// The host people know, with the scheme and API path under Advanced.
    fn direct_fields(&self, enabled: bool, cx: &mut Context<Settings>) -> AnyElement {
        let target = self.direct_target(cx);
        let secure = match &target {
            Ok(Some((secure, _))) => *secure,
            _ => self.secure.unwrap_or(true),
        };
        let problem = match &target {
            Err(address::AddressError::Scheme(scheme)) => Some(format!(
                "Angelos connects with ws, wss, http or https, not {scheme}."
            )),
            Err(address::AddressError::UserInfo) => Some(USER_INFO.to_owned()),
            Ok(_) => None,
        };
        let url = match target {
            Ok(Some((_, url))) => Some(url),
            _ => None,
        };
        let local = button(
            "local-gateway",
            if self.local {
                "Runs on this Mac ✓"
            } else {
                "Runs on this Mac"
            },
            self.local,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(|this, _, _, cx| {
                if let Some(form) = &mut this.gateway_form {
                    form.local = !form.local;
                    cx.notify();
                }
            }))
        });
        let advanced =
            disclosure("gateway-advanced", "Advanced", self.advanced, enabled).when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.gateway_form {
                        form.advanced = !form.advanced;
                        cx.notify();
                    }
                }))
            });
        // Follows the address until it is pressed; from then on, the choice stays.
        let wss = button(
            "gateway-wss",
            if secure {
                "Secure connection (wss) ✓"
            } else {
                "Secure connection (wss)"
            },
            secure,
            enabled,
        )
        .when(enabled, |b| {
            b.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(form) = &mut this.gateway_form {
                    form.secure = Some(!secure);
                    cx.notify();
                }
            }))
        });
        let insecure_password = self.kind == CREDENTIAL_PASSWORD
            && address::is_insecure_non_loopback(&self.address.read(cx).content, self.secure);
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(labeled_hint(
                "Address",
                self.address.clone(),
                "Host or host:port. You can paste a full URL too.",
            ))
            .children(
                problem.map(|problem| div().text_sm().text_color(theme::danger()).child(problem)),
            )
            .when(insecure_password, |fields| {
                fields.child(
                    div().flex().items_start().gap_2().px_2().py(px(6.)).rounded(px(6.))
                        .bg(theme::warning_soft()).text_sm().text_color(theme::warning())
                        .child(theme::icon("triangle-alert", 13., theme::warning()))
                        .child(gateway_auth::INSECURE_PASSWORD_WARNING),
                )
            })
            .child(div().flex().child(local))
            .child(div().flex().child(advanced))
            .when(self.advanced, |fields| {
                fields.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .pl_3()
                        .border_l_1()
                        .border_color(theme::border())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().flex().child(wss))
                                .child(div().text_xs().text_color(theme::muted()).child(
                                    "On for internet hosts. Turn off for a gateway on your own \
                                     network that has no certificate.",
                                )),
                        )
                        .child(labeled("API path", self.api_path.clone()))
                        .children(url.map(|url| {
                            div()
                                .text_sm()
                                .text_color(theme::muted())
                                .child(format!("Connects to {url}"))
                        })),
                )
            })
            .into_any_element()
    }

    /// SSH, unchanged: only the endpoint's path and query are used.
    fn ssh_fields(&self) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(labeled("WebSocket endpoint", self.endpoint.clone()))
            .child(labeled("SSH host", self.host.clone()))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(labeled("SSH user", self.user.clone()))
                    .child(labeled("SSH port", self.port.clone())),
            )
            .child(labeled("Private key path", self.key.clone()))
            .child(labeled("Remote gateway port", self.remote_port.clone()))
            .into_any_element()
    }
}

fn desktop_app_version() -> String {
    format!("{} {}", std::env::consts::OS, env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_status::{Load, StatusTab};
    use gpui::TestAppContext;
    use tokio::sync::mpsc;

    fn device() -> DeviceSettings {
        DeviceSettings {
            hide_nous_models: false,
            notifications: NotificationPrefs::default(),
            bot_relay: false,
            cache_dir: std::env::temp_dir().join(format!("hermes-settings-{}", std::process::id())),
        }
    }

    /// The pages MR 4 left out are rows now, and each opens its own page.
    #[gpui::test]
    fn the_new_rows_are_in_the_sidebar_and_open_their_pages(cx: &mut TestAppContext) {
        let listed: Vec<Page> = crate::settings_nav::sidebar()
            .iter()
            .flat_map(|group| group.pages.iter().copied())
            .collect();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        for page in [
            Page::Notifications,
            Page::Storage,
            Page::BotRelay,
            Page::Status,
            Page::About,
        ] {
            assert!(listed.contains(&page), "{page:?}");
            window_cx.update(|_, cx| {
                view.update(cx, |settings, cx| {
                    settings.select(page, cx);
                    assert_eq!(settings.page, page);
                    cx.notify();
                })
            });
            // Draws the page.
            window_cx.run_until_parked();
        }
    }

    /// Notifications: a switch tells the window (which applies and remembers it); Sound waits
    /// while notices are off.
    #[gpui::test]
    fn the_notification_switches_reach_the_window(cx: &mut TestAppContext) {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        window_cx.update(|_, cx| {
            let heard = heard.clone();
            cx.subscribe(&view, move |_, event: &Event, _| {
                if let Event::Notifications(prefs) = event {
                    heard.borrow_mut().push(*prefs);
                }
            })
            .detach();
            view.update(cx, |settings, cx| {
                settings.select(Page::Notifications, cx);
                settings.set_notification_prefs(|prefs| prefs.badge = false, cx);
                // The same value again says nothing.
                settings.set_notification_prefs(|prefs| prefs.badge = false, cx);
                settings.set_notification_prefs(|prefs| prefs.enabled = false, cx);
                assert!(!settings.notification_prefs.sound_switch_enabled());
            });
        });
        let heard = heard.borrow();
        assert_eq!(heard.len(), 2);
        assert!(!heard[0].badge && heard[0].enabled);
        assert!(!heard[1].enabled);
    }

    /// Bot relay: the switch asks the gateway worker to run the relay and how it runs, and the
    /// answer shows on the page.
    #[gpui::test]
    fn the_bot_relay_switch_asks_the_worker(cx: &mut TestAppContext) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                settings.select(Page::BotRelay, cx);
                settings.set_bot_relay(true, cx);
            })
        });
        assert!(matches!(rx.try_recv(), Ok(Request::SetBotRelay(true))));
        assert!(matches!(rx.try_recv(), Ok(Request::BotRelayStatus)));
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                settings.relay_received(
                    hermes_core::BotRelayStatus {
                        enabled: true,
                        routes: 2,
                        gateways: 1,
                        delivered: 0,
                        waiting: 0,
                        last_error: None,
                    },
                    cx,
                );
                assert!(settings.relay_status.as_ref().is_some_and(|s| s.enabled));
                settings.set_bot_relay(false, cx);
                assert!(settings.relay_poll.is_none());
            })
        });
        assert!(matches!(rx.try_recv(), Ok(Request::SetBotRelay(false))));
    }

    /// Status & usage reads its shown tab for the selected profile; an answer that comes back
    /// after the owner picked another profile is dropped.
    #[gpui::test]
    fn status_and_usage_drops_an_answer_for_another_profile(cx: &mut TestAppContext) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        let first = window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                settings.sync(
                    Vec::new(),
                    true,
                    Some("casa".into()),
                    Some("casa".into()),
                    vec!["default".into(), "work".into()],
                    None,
                    cx,
                );
                settings.select(Page::Status, cx);
                settings.attempt
            })
        });
        let Ok(Request::Settings {
            id,
            target,
            page: Page::Status,
            work: Work::Status(StatusRead::Overview),
        }) = rx.try_recv()
        else {
            panic!("Status & usage asks for its Overview")
        };
        assert_eq!(id, first);
        assert_eq!(target.profile, "default");
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                // The read failed: the tab says so and can be read again.
                settings.received(id, Err("Gateway is not connected.".into()), cx);
                assert!(matches!(
                    settings.status_page.overview,
                    Some(Load::Failed(_))
                ));
                assert_eq!(settings.status_page.tab, StatusTab::Overview);
                settings.choose_profile("work".into(), cx);
                assert_eq!(settings.status_page.overview, Some(Load::Loading));
            })
        });
        let Ok(Request::Settings { id: second, target, .. }) = rx.try_recv() else {
            panic!("a new profile is read again")
        };
        assert_eq!(target.profile, "work");
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                // An answer for the first request comes too late.
                settings.received(first, Err("late".into()), cx);
                assert_eq!(settings.status_page.overview, Some(Load::Loading));
                // The gateway moved on while the second was out: dropped as well.
                settings.sync(
                    Vec::new(),
                    true,
                    Some("lab".into()),
                    Some("lab".into()),
                    vec!["default".into()],
                    None,
                    cx,
                );
                settings.received(second, Err("late".into()), cx);
                assert_ne!(
                    settings.status_page.overview,
                    Some(Load::Failed("late".into()))
                );
            })
        });
    }

    #[gpui::test]
    fn destructive_prompt_traps_focus_restores_on_close_clears_on_reset_and_guards_pairing(
        cx: &mut TestAppContext,
    ) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));

        // Focus a background control before opening the confirmation modal.
        let prior_focus = window_cx.update(|window, cx| {
            let focus = view.read(cx).filter.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            assert!(focus.is_focused(window));
            focus
        });

        // Opening confirm_removal with a P2P unpair command creates Cancel + 2 actions.
        let (cancel_focus, action_focuses) = window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                settings.confirm_removal(
                    window,
                    "Home",
                    "gw-1".into(),
                    Some("hermes-p2p unpair 'mac'".into()),
                    cx,
                );
                let prompt = settings
                    .confirm_prompt
                    .as_ref()
                    .expect("confirm modal opened");
                assert!(
                    prompt.cancel_focus.is_focused(window),
                    "Cancel must hold initial keyboard focus on destructive prompts"
                );
                assert_eq!(prompt.action_focuses.len(), 2);
                (prompt.cancel_focus.clone(), prompt.action_focuses.clone())
            })
        });
        // Render a frame so the modal's buttons and Settings' `capture_action` listeners enter
        // GPUI's dispatch tree before dispatching real FocusNext / FocusPrev actions.
        window_cx.run_until_parked();

        // Dispatch real FocusNext actions: Cancel -> action 0 -> action 1 -> Cancel.
        window_cx.dispatch_action(crate::window::FocusNext);
        window_cx.update(|window, _| {
            assert!(action_focuses[0].is_focused(window));
        });
        window_cx.dispatch_action(crate::window::FocusNext);
        window_cx.update(|window, _| {
            assert!(action_focuses[1].is_focused(window));
        });
        window_cx.dispatch_action(crate::window::FocusNext);
        window_cx.update(|window, _| {
            assert!(cancel_focus.is_focused(window));
        });

        // Dispatch real FocusPrev action: wraps backwards inside modal without escaping.
        window_cx.dispatch_action(crate::window::FocusPrev);
        window_cx.update(|window, _| {
            assert!(action_focuses[1].is_focused(window));
            assert!(!prior_focus.is_focused(window));
        });

        window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                // Switching pages is ignored while a confirmation modal is open.
                let original_page = settings.page;
                settings.select(Page::Models, cx);
                assert!(settings.page == original_page);

                // Escape cancels the confirmation without removing the gateway and restores focus.
                assert!(settings.dismiss(window, cx));
                assert!(settings.confirm_prompt.is_none());
                assert!(
                    prior_focus.is_focused(window),
                    "Closing the confirmation modal must restore previous focus"
                );
            });
        });
        assert!(rx.try_recv().is_err(), "Cancelling must not send Remove");

        // Changing the connected gateway under an open modal clears it AND restores focus on render.
        window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                settings.confirm_removal(window, "Home", "gw-1".into(), None, cx);
                assert!(settings.confirm_prompt.is_some());
                assert!(!prior_focus.is_focused(window));
                settings.sync(
                    Vec::new(),
                    true,
                    Some("gw-2".into()),
                    Some("gw-2".into()),
                    vec!["default".into()],
                    None,
                    cx,
                );
                assert!(settings.confirm_prompt.is_none());
            });
        });
        window_cx.run_until_parked();
        window_cx.update(|window, _| {
            assert!(
                prior_focus.is_focused(window),
                "Gateway change under an open modal must restore previous focus on next render"
            );
        });

        // `reset_page` must clear any open confirmation modal and restore focus on render.
        window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                settings.confirm_removal(window, "Home", "gw-1".into(), None, cx);
                assert!(settings.confirm_prompt.is_some());
                settings.reset_page();
                assert!(
                    settings.confirm_prompt.is_none(),
                    "Settings::reset_page must clear confirm_prompt"
                );
                cx.notify();
            });
        });
        window_cx.run_until_parked();
        window_cx.update(|window, _| {
            assert!(prior_focus.is_focused(window));
        });

        // Escape while a P2P pairing is in flight must not clear `gateway_form`.
        window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                settings.gateway_form = Some(settings.new_gateway_form(None, cx));
                settings.pairing = Some((1, None));
                assert!(settings.dismiss(window, cx));
                assert!(
                    settings.gateway_form.is_some(),
                    "Escape must not dismiss gateway form during active P2P pairing"
                );
                settings.pairing = None;
                assert!(settings.dismiss(window, cx));
                assert!(settings.gateway_form.is_none());
            });
        });
    }

    #[gpui::test]
    fn cmd_k_is_ignored_while_settings_confirmation_modal_is_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = crate::window::Desktop::new(path, Some(window), cx);
            desktop.set_test_requests_and_open_settings(tx, cx);
            desktop
        });

        let old_button_focus = window_cx.update(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let settings = view.read(cx).test_settings();
            settings.update(cx, |settings, cx| {
                settings.confirm_removal(window, "Home", "gw-1".into(), None, cx);
            });
            focus
        });
        window_cx.run_until_parked();

        // Dispatching ShowPalette (⌘K) must not hide Settings or leave a stale confirm modal.
        window_cx.dispatch_action(crate::window::ShowPalette);
        view.read_with(window_cx, |desktop, cx| {
            assert!(desktop.is_settings_open());
            assert!(!desktop.is_palette_open());
            assert!(desktop.test_settings().read(cx).has_confirm_prompt());
        });

        // Opening an alerted chat hides Settings, clears the modal, and drops any deferred focus
        // restore so reopening Settings later does NOT move focus back to `old_button_focus`.
        let other_focus = window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.test_open_alerted(("gw-1".into(), "s-1".into()), cx);
            });
            assert!(!view.read(cx).is_settings_open());
            let settings = view.read(cx).test_settings();
            assert!(!settings.read(cx).has_confirm_prompt());
            assert!(
                settings.read(cx).pending_focus_restore.is_none(),
                "hiding Settings must clear pending_focus_restore"
            );

            let other = cx.focus_handle();
            window.focus(&other, cx);
            view.update(cx, |desktop, cx| desktop.test_show_settings(cx));
            other
        });
        window_cx.run_until_parked();
        window_cx.update(|window, _| {
            assert!(
                !old_button_focus.is_focused(window),
                "reopening Settings must not restore focus to a stale pre-close modal trigger"
            );
            assert!(other_focus.is_focused(window));
        });
    }
}
