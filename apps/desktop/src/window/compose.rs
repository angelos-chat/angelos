//! The composer's controls: the model and reasoning effort pickers, Steer, the queue behind a
//! running turn, pasted and dropped files, and the button back to the newest message.

use std::{path::PathBuf, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, ClipboardEntry, Context, ExternalPaths, Focusable,
    ImageFormat, KeyDownEvent, MouseButton, SharedString, Window, div, point, prelude::*, px,
};
use hermes_core::{
    composer::{composer_reasoning_levels, model_provider_hidden},
    design::{
        HeldPick, HeldPicks, TodoItemState, composer_holds_picks, held_picks_hold, held_picks_is_empty,
        held_picks_next, held_picks_settle, held_picks_shown, todo_item_state, todo_progress,
    },
    models::{ModelOptions, ModelProvider, PendingSubmission, SessionInfoUpdate},
};

use super::Desktop;

/// Focus-map key of the strip's "+N more" button (chip ids are paths or URLs, never this).
const PREVIEW_MORE_FOCUS: &str = "\u{0}preview-more";
use crate::{
    chat_open::{ComposeKind, ComposeRoute, HistoryView, compose_route},
    composing::{ComposeDone, ComposeWork},
    gateway::Request,
    theme,
    transcript::away_from_end,
};

/// The prompts waiting behind the running turn. One that `started` is that turn itself; with
/// none started nothing waits (as the Swift app reads the queue).
pub fn queued(pending: &[PendingSubmission]) -> Vec<&PendingSubmission> {
    if !pending.iter().any(|row| row.status == "started") {
        return Vec::new();
    }
    pending
        .iter()
        .filter(|row| row.status != "started" && row.status != "terminal")
        .collect()
}

/// `provider/model` ids read by their last part.
fn short(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

/// Whether every word typed is somewhere in the model's or its provider's name.
fn model_matches(query: &str, model: &str, provider: &str) -> bool {
    let both = format!("{model} {provider}").to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| both.contains(word))
}

/// A small grey title over a group of a menu's rows.
fn menu_heading(text: String) -> gpui::Div {
    div()
        .flex_none()
        .px_2()
        .pt_2()
        .pb_1()
        .text_xs()
        .text_color(theme::muted())
        .child(text)
}

/// A reasoning level as the phone apps name it: `xhigh` reads "Extra high", the rest take a
/// capital. A level this app does not know keeps the gateway's word.
fn effort_label(level: &str) -> String {
    if level == "xhigh" {
        return "Extra high".into();
    }
    let mut chars = level.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn provider_title(provider: &ModelProvider) -> String {
    if provider.name.is_empty() {
        provider.slug.clone()
    } else {
        provider.name.clone()
    }
}

impl Desktop {
    pub(super) fn row_model(&self, id: &str) -> Option<String> {
        self.profiles
            .iter()
            .flat_map(|group| group.sessions.iter().chain(&group.messaging))
            .find(|row| row.session_id == id)
            .and_then(|row| row.model.clone())
            .filter(|model| !model.is_empty())
    }

    fn can_pick_options(&self) -> bool {
        // A chat on its way, or whose read failed, takes picks too, busy or not (§3o.C).
        self.active_draft.as_ref().map_or(
            self.connected && (self.session.is_some() || self.lent_opening().is_some()),
            |draft| self.can_switch() && !hermes_core::design::draft_identity_locked(draft.phase.clone()),
        )
    }

    /// The core's `composer_holds_picks` for the chat on screen (§3o.C): a pick is held, not
    /// sent, while its history is not in or what was picked meanwhile is still being applied.
    pub(super) fn holds_picks(&self) -> bool {
        self.lent_opening().is_some()
            || composer_holds_picks(self.history_view().send_ready(), self.chat.held.clone())
    }

    /// What the model and effort pills show (§3o.C): the chat's settings, or what is known of the
    /// chat on its way while it has the composer, with what was picked meanwhile over them.
    pub(super) fn shown_settings(&self) -> SessionInfoUpdate {
        let (held, reported) = match self.lent_opening() {
            Some(opening) => {
                let known = self.live.get(&opening.key);
                let reported = SessionInfoUpdate {
                    model: known
                        .and_then(|chat| chat.model.clone())
                        .or_else(|| self.row_model(&opening.key.1)),
                    provider: known.and_then(|chat| chat.provider.clone()),
                    reasoning_effort: known.and_then(|chat| chat.effort.clone()),
                    fast: known.map(|chat| chat.fast),
                    ..Default::default()
                };
                (opening.held.clone(), reported)
            }
            None => {
                let reported = SessionInfoUpdate {
                    model: self.chat.model.clone(),
                    provider: self.chat.provider.clone(),
                    reasoning_effort: self.chat.effort.clone(),
                    fast: Some(self.chat.fast),
                    ..Default::default()
                };
                (self.chat.held.clone(), reported)
            }
        };
        held_picks_shown(held, reported)
    }

    /// Send's place shows the loading ring (§3o.C, core `composer_send_loading`): the chat's new
    /// messages are on their way, or what was picked meanwhile is being applied. A failed read, a
    /// gateway not connected or paused, and a new chat keep their Send as before.
    pub(super) fn send_loading(&self) -> bool {
        if self.active_draft.is_some() {
            return false;
        }
        let view = self.history_view();
        let held = match self.lent_opening() {
            Some(opening) => opening.held.clone(),
            None => self.chat.held.clone(),
        };
        hermes_core::design::composer_send_loading(
            self.connected && !self.current_gateway_paused(),
            matches!(view, HistoryView::Skeleton | HistoryView::LoadingNew),
            view.send_ready(),
            held,
        )
    }

    /// The models the picker offers: the chat on its way's profile's while it has the composer.
    fn shown_models(&self) -> Option<&Result<ModelOptions, String>> {
        match self.lent_opening() {
            Some(opening) => opening.models.as_ref(),
            None => self.chat.models.as_ref(),
        }
    }

    /// Applies what was picked while the chat loaded (§3o.C): one pick at a time, in the core's
    /// order, through the pickers' own requests; Send comes back once nothing is held. A refused
    /// pick says so as the picker does (a guarded model asks first), and the pill shows the
    /// gateway's value again.
    pub(super) fn apply_held(&mut self, cx: &mut Context<Self>) {
        if self.chat.applying.is_some()
            || self.session.is_none()
            || (!self.background && !self.history_view().send_ready())
        {
            return;
        }
        let Some(pick) = held_picks_next(self.chat.held.clone()) else {
            return;
        };
        let work = match &pick {
            HeldPick::Model { model, provider } => ComposeWork::Model {
                model: model.clone(),
                provider: provider.clone().unwrap_or_default(),
            },
            HeldPick::Reasoning { effort } => ComposeWork::Reasoning(effort.clone()),
            HeldPick::Fast { enabled } => ComposeWork::Fast(*enabled),
            // The Mac sets the approval mode in Settings, not per chat: nothing holds one.
            HeldPick::ApprovalMode { .. } => {
                self.chat.held = held_picks_settle(std::mem::take(&mut self.chat.held), pick);
                return self.apply_held(cx);
            }
        };
        let request = Request::Compose {
            gateway: self.chat.gateway.clone(),
            id: self.chat.id.clone(),
            profile: self.chat.profile.clone(),
            work,
        };
        if self.send(request, cx) {
            self.chat.applying = Some(pick);
        } else {
            // The worker stopped: nothing more can be applied.
            self.chat.held = HeldPicks::default();
        }
    }

    pub(super) fn compose(&mut self, mut work: ComposeWork, cx: &mut Context<Self>) -> bool {
        if !self.can_pick_options() {
            return false;
        }
        if let Some(draft) = self.active_draft.as_mut() {
            match work {
                ComposeWork::Models if self.connected => work = ComposeWork::DraftModels,
                ComposeWork::Models => {
                    if self.chat.models.is_none() {
                        self.chat.models = self.bot_models.clone().or_else(|| Some(Err("Offline".into())));
                    }
                    return true;
                }
                ComposeWork::Model { model, provider } => {
                    self.chat.model = Some(model);
                    self.chat.provider = Some(provider);
                    draft.model = self.chat.model.clone();
                    draft.provider = self.chat.provider.clone();
                    self.save_active_draft(cx);
                    cx.notify();
                    return true;
                }
                ComposeWork::Reasoning(effort) => {
                    self.chat.effort = Some(effort);
                    draft.reasoning = self.chat.effort.clone();
                    self.save_active_draft(cx);
                    cx.notify();
                    return true;
                }
                ComposeWork::Fast(enabled) => {
                    self.chat.fast = enabled;
                    draft.fast = Some(enabled);
                    self.save_active_draft(cx);
                    cx.notify();
                    return true;
                }
                _ => return false,
            }
        }
        // §3o.C: while the history is not in, a pick is held and shown, the model list is still
        // read, and the rest waits as Send does.
        let kind = match work {
            ComposeWork::Model { .. } | ComposeWork::Reasoning(_) | ComposeWork::Fast(_) => {
                ComposeKind::Setting
            }
            ComposeWork::Models | ComposeWork::DraftModels => ComposeKind::ModelList,
            _ => ComposeKind::Other,
        };
        match compose_route(kind, self.holds_picks()) {
            ComposeRoute::Wait => return false,
            ComposeRoute::Hold => {
                let pick = match work {
                    ComposeWork::Model { model, provider } => HeldPick::Model {
                        model,
                        provider: Some(provider),
                    },
                    ComposeWork::Reasoning(effort) => HeldPick::Reasoning { effort },
                    ComposeWork::Fast(enabled) => HeldPick::Fast { enabled },
                    _ => return false,
                };
                let lent = self.lent_opening().is_some();
                match self.opening.as_mut().filter(|_| lent) {
                    Some(opening) => opening.held = held_picks_hold(std::mem::take(&mut opening.held), pick),
                    None => self.chat.held = held_picks_hold(std::mem::take(&mut self.chat.held), pick),
                }
                self.update_composer(cx);
                cx.notify();
                return true;
            }
            ComposeRoute::Send => {}
        }
        // The chat on its way has no session here yet: its profile's models.
        if let Some(opening) = self.lent_opening() {
            let profile = opening
                .reopen
                .as_ref()
                .map_or_else(|| self.chat.profile.clone(), |reopen| reopen.profile().to_owned());
            let request = Request::Compose {
                gateway: opening.key.0.clone(),
                id: opening.key.1.clone(),
                profile,
                work: ComposeWork::DraftModels,
            };
            return self.send(request, cx);
        }
        let request = Request::Compose {
            gateway: self.chat.gateway.clone(),
            id: self.chat.id.clone(),
            profile: self.chat.profile.clone(),
            work,
        };
        self.send(request, cx)
    }

    pub(super) fn composed(
        &mut self,
        done: ComposeDone,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        // A held pick's answer, applied or refused, settles it (§3o.C).
        let settles = matches!(
            done,
            ComposeDone::Model { .. }
                | ComposeDone::Reasoning(_)
                | ComposeDone::Fast(_)
                | ComposeDone::Failed { text: None, .. }
        );
        match done {
            ComposeDone::Models(result) => {
                if let Ok(options) = &result {
                    if self.chat.model.is_none() {
                        self.chat.model = options.model.clone();
                    }
                    if self.chat.provider.is_none()
                        && self.chat.model.as_deref().map(short)
                            == options.model.as_deref().map(short)
                    {
                        self.chat.provider = options.provider.clone();
                    }
                }
                self.chat.models = Some(result);
            }
            ComposeDone::Model {
                model,
                provider,
                status,
                message,
            } => match status.as_str() {
                "confirmation_required" => {
                    self.chat.model_confirmation = Some((
                        model,
                        Some(provider),
                        message
                            .unwrap_or_else(|| "The gateway asks before using this model.".into()),
                    ));
                }
                "deferred" => {
                    self.notice = format!("{} will be used from the next turn.", short(&model));
                }
                _ => {
                    self.chat.model = Some(model);
                    self.chat.provider = Some(provider);
                }
            },
            ComposeDone::Reasoning(effort) => {
                self.pick(|pick| pick.effort = Some(effort.clone()));
                self.chat.effort = Some(effort);
            }
            ComposeDone::Fast(enabled) => {
                self.pick(|pick| pick.fast = Some(enabled));
                self.chat.fast = enabled;
            }
            ComposeDone::Steered { text, status } => {
                let rejected = status == "rejected";
                self.chat.transcript.push_notice(
                    if rejected {
                        "The turn did not take the steer.".into()
                    } else {
                        format!("Steering: {text}")
                    },
                    if rejected {
                        hermes_core::design::NoticeLevel::Warning
                    } else {
                        hermes_core::design::NoticeLevel::Info
                    },
                );
                if status == "rejected" {
                    self.give_back(text, cx);
                }
            }
            ComposeDone::Unqueued { admission, edit } => {
                self.chat
                    .pending
                    .retain(|row| row.admission_id != admission);
                if let Some(text) = edit {
                    self.give_back(text, cx);
                }
            }
            ComposeDone::SteeredQueued => {}
            ComposeDone::Paths { word, items } => {
                if window.is_some_and(|window| self.composer_focus(cx).is_focused(window)) {
                    self.paths_completed(word, items);
                }
            }
            ComposeDone::Failed { message, text } => {
                self.notice = message;
                if let Some(text) = text {
                    self.give_back(text, cx);
                }
            }
        }
        if settles && let Some(pick) = self.chat.applying.take() {
            self.chat.held = held_picks_settle(std::mem::take(&mut self.chat.held), pick);
            self.apply_held(cx);
            self.update_composer(cx);
        }
        cx.notify();
    }

    /// Returns words to the composer of the chat they came from, unless something newer is there.
    fn give_back(&mut self, text: String, cx: &mut Context<Self>) {
        if self.background {
            if self.chat.draft.is_empty() {
                self.chat.draft = text;
            }
            return;
        }
        self.composer.update(cx, |input, cx| {
            if input.content.is_empty() {
                input.restore_draft(text, cx);
            }
        });
    }

    pub(super) fn steer(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).content.trim().to_owned();
        if !text.is_empty() && self.compose(ComposeWork::Steer(text), cx) {
            self.composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        }
    }

    // MARK: - Files

    pub(super) fn can_attach(&self) -> bool {
        // Files wait while a chat loads, and while what was picked meanwhile is applied (§3o.C).
        self.can_switch() && self.active_draft.as_ref().map_or(
            self.connected
                && self.session.is_some()
                && !self.chat.submit.sending
                && self.lent_opening().is_none()
                && held_picks_is_empty(self.chat.held.clone()),
            |draft| !draft.is_sending(),
        )
    }

    pub(super) fn attach_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if !self.can_attach() {
            return;
        }
        let mut skipped = false;
        for path in paths {
            if !path.is_file() {
                skipped = true;
            } else if !self.chat.attachments.contains(path) {
                self.chat.attachments.push(path.clone());
            }
        }
        self.save_active_draft(cx);
        if skipped {
            self.notice = "Folders cannot be attached.".into();
        }
        self.update_composer(cx);
    }

    pub(super) fn dropped(&mut self, files: &ExternalPaths, cx: &mut Context<Self>) {
        self.attach_paths(files.paths(), cx);
    }

    /// Takes an image or copied files from the clipboard; `false` leaves text to the composer.
    pub(super) fn paste_files(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(clipboard) = cx.read_from_clipboard() else {
            return false;
        };
        let has_text = clipboard.text().is_some_and(|text| !text.is_empty());
        for entry in clipboard.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(files) => {
                    let paths = files.paths().to_vec();
                    self.attach_paths(&paths, cx);
                    return true;
                }
                // Copying from a page often brings both: the words win.
                ClipboardEntry::Image(image) if !has_text => {
                    let extension = match image.format {
                        ImageFormat::Png => "png",
                        ImageFormat::Jpeg => "jpg",
                        ImageFormat::Webp => "webp",
                        ImageFormat::Gif => "gif",
                        ImageFormat::Tiff => "tiff",
                        ImageFormat::Bmp => "bmp",
                        _ => {
                            self.notice = "That kind of image cannot be attached.".into();
                            return true;
                        }
                    };
                    let directory = crate::media_store::paste_dir();
                    let path = directory.join(format!(
                        "pasted-{}.{extension}",
                        uuid::Uuid::new_v4().simple()
                    ));
                    match crate::media_store::ensure_private_dir(&directory)
                        .and_then(|()| std::fs::write(&path, &image.bytes))
                    {
                        Ok(()) => {
                            self.attach_paths(&[path], cx);
                            let keep: Vec<PathBuf> = self
                                .chat
                                .attachments
                                .iter()
                                .chain(self.draft_store.attachment_paths())
                                .chain(self.live.values().flat_map(|chat| chat.attachments.iter()))
                                .cloned()
                                .collect();
                            crate::media_store::prune_paste_cache_keeping(&keep);
                        }
                        Err(error) => {
                            self.notice = format!("Could not keep the pasted image: {error}")
                        }
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    // MARK: - Views

    /// A pill of the composer: an icon and a short label that opens a menu.
    fn pill(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        aria_label: String,
        open: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = self.can_pick_options();
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(aria_label)
            .aria_expanded(open)
            .max_w(px(240.))
            .px_2()
            .py(px(3.))
            .rounded_full()
            .bg(theme::hover())
            .flex()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(theme::muted())
            .child(theme::icon(icon, 12., theme::muted()))
            .child(div().min_w_0().truncate().child(label))
            .when(!enabled, |pill| pill.aria_description("Disabled"))
            .when(enabled, |pill| {
                pill.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|pill| pill.bg(theme::selected()))
            })
    }

    /// The model pill and, when open, its menu.
    pub(super) fn model_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = self
            .shown_settings()
            .model
            .as_deref()
            .map(short)
            .unwrap_or("Model")
            .to_owned();
        let pill = self
            .pill(
                "model-pill",
                "cpu",
                label.clone(),
                format!("Model picker: {label}"),
                self.model_open,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_model_picker(window, cx);
            }));
        let menu = self.model_open.then(|| {
            theme::popover(
                self.viewport,
                gpui::Anchor::BottomLeft,
                point(px(0.), px(-4.)),
                div().w(px(280.)).child(self.model_menu(cx)),
                cx.listener(|this, _, _, cx| {
                    this.model_open = false;
                    cx.notify();
                }),
            )
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .children(menu)
            .child(pill)
            .into_any_element()
    }

    /// The reasoning effort pill and, when open, its menu with fast mode.
    pub(super) fn effort_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.shown_settings();
        let fast = shown.fast == Some(true);
        let label = shown
            .reasoning_effort
            .as_deref()
            .filter(|effort| !effort.is_empty())
            .map_or_else(|| "Effort".into(), effort_label);
        let aria_label = if fast {
            format!("Reasoning effort: {label}, fast mode on")
        } else {
            format!("Reasoning effort: {label}")
        };
        let pill = self
            .pill(
                "effort-pill",
                if fast { "zap" } else { "gauge" },
                label,
                aria_label,
                self.effort_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.can_pick_options() {
                    return;
                }
                this.effort_open = !this.effort_open;
                this.model_open = false;
                cx.notify();
            }));
        let menu = self.effort_open.then(|| {
            theme::popover(
                self.viewport,
                gpui::Anchor::BottomLeft,
                point(px(0.), px(-4.)),
                div().w(px(200.)).child(self.effort_menu(cx)),
                cx.listener(|this, _, _, cx| {
                    this.effort_open = false;
                    cx.notify();
                }),
            )
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .children(menu)
            .child(pill)
            .into_any_element()
    }

    /// The reasoning levels, then fast mode. A level closes the menu; fast mode turns in place.
    fn effort_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.shown_settings();
        let efforts = composer_reasoning_levels()
            .into_iter()
            .enumerate()
            .map(|(index, effort)| {
                let current = shown.reasoning_effort.as_ref() == Some(&effort);
                theme::menu_row(
                    ("effort-option", index),
                    current.then_some("check"),
                    SharedString::from(effort_label(&effort)),
                    true,
                )
                .aria_selected(current)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.effort_open = false;
                    this.compose(ComposeWork::Reasoning(effort.clone()), cx);
                    cx.notify();
                }))
            });
        let fast = shown.fast == Some(true);
        div()
            .flex()
            .flex_col()
            .child(menu_heading("Reasoning".into()))
            .children(efforts)
            .child(div().my_1().h(px(1.)).bg(theme::border()))
            .child(
                theme::menu_row(
                    "fast-mode",
                    Some("zap"),
                    if fast {
                        "Fast mode: on"
                    } else {
                        "Fast mode: off"
                    },
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.compose(ComposeWork::Fast(!fast), cx);
                })),
            )
            .into_any_element()
    }

    fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut models = Vec::new();
        let query = self.model_search.read(cx).content.clone();
        let shown = self.shown_settings();
        match self.shown_models() {
            None => models.push(menu_heading("Loading models…".into()).into_any_element()),
            Some(Err(error)) => models.push(menu_heading(error.clone()).into_any_element()),
            Some(Ok(options)) => {
                let current_provider = shown.provider.as_deref().or(options.provider.as_deref());
                let hidden_current = current_provider
                    .is_some_and(|slug| model_provider_hidden(slug, self.hide_nous_models))
                    || options.providers.iter().any(|entry| {
                        model_provider_hidden(&entry.slug, self.hide_nous_models)
                            && current_provider.map_or(entry.is_current, |name| name == entry.name)
                    });
                if let Some(model) = shown.model.as_deref().filter(|_| hidden_current) {
                    models.push(
                        menu_heading(format!(
                            "This chat uses {model}, a Nous Research model hidden from this picker."
                        ))
                        .into_any_element(),
                    );
                }
                let mut index: usize = 0;
                for provider in options.providers.iter().filter(|provider| {
                    !model_provider_hidden(&provider.slug, self.hide_nous_models)
                }) {
                    let title = provider_title(provider);
                    let found: Vec<&String> = provider
                        .models
                        .iter()
                        .filter(|model| model_matches(&query, model, &title))
                        .collect();
                    if found.is_empty() {
                        continue;
                    }
                    models.push(menu_heading(title).into_any_element());
                    for model in found {
                        index += 1;
                        // The gateway may name a model with or without its `provider/` prefix,
                        // and the provider by its slug or its name.
                        let current = shown.model.as_deref().map(short) == Some(short(model))
                            && shown.provider.as_ref().is_none_or(|p| {
                                p == &provider.slug || p == &provider.name || provider.is_current
                            });
                        let (model, provider) = (model.clone(), provider.slug.clone());
                        models.push(
                            theme::menu_row(
                                ("model-option", index),
                                current.then_some("check"),
                                SharedString::from(model.clone()),
                                true,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_model(model.clone(), provider.clone(), cx);
                            }))
                            .into_any_element(),
                        );
                    }
                }
                if index == 0 {
                    models.push(menu_heading("No matching models.".into()).into_any_element());
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(theme::icon("search", 12., theme::muted()))
                    .child(div().flex_1().min_w_0().child(self.model_search.clone())),
            )
            .child(
                div()
                    .id("model-list")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(models),
            )
            .into_any_element()
    }

    fn choose_model(&mut self, model: String, provider: String, cx: &mut Context<Self>) {
        self.model_open = false;
        self.compose(ComposeWork::Model { model, provider }, cx);
        cx.notify();
    }

    /// Return in the search field takes the first model listed.
    pub(super) fn take_first_model(&mut self, cx: &mut Context<Self>) {
        let query = self.model_search.read(cx).content.clone();
        let Some(Ok(options)) = self.shown_models() else {
            return;
        };
        let first = options
            .providers
            .iter()
            .filter(|provider| !model_provider_hidden(&provider.slug, self.hide_nous_models))
            .find_map(|provider| {
                let title = provider_title(provider);
                let model = provider
                    .models
                    .iter()
                    .find(|model| model_matches(&query, model, &title))?;
                Some((model.clone(), provider.slug.clone()))
            });
        if let Some((model, provider)) = first {
            self.choose_model(model, provider, cx);
        }
    }

    /// A card over the composer (to-dos, the queue): SURFACE + BORDER, r14, a header 38 high.
    fn stack_card(id: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .occlude()
            .rounded(px(14.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface())
            .overflow_hidden()
    }

    /// A stack card's header: its glyph, title, a MUTED line and a chevron (up when folded).
    fn stack_header(
        id: &'static str,
        glyph: &'static str,
        title: String,
        line: Option<String>,
        open: bool,
        label: String,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .focus_visible(|style| style.border_2().border_color(theme::accent()))
            .min_h(px(38.))
            .px(px(14.))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(13.))
            .line_height(px(20.))
            .cursor_pointer()
            .hover(|header| header.bg(theme::hover()))
            .child(theme::icon(glyph, 15., theme::muted()))
            .child(
                theme::tabular(title)
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::muted())
                    .children(line),
            )
            .child(theme::icon(
                if open { "chevron-down" } else { "chevron-up" },
                14.,
                theme::faint(),
            ))
    }

    /// The agent's to-dos (README §2 "To-dos", rule R6): "To-dos 2/4" and the item in progress,
    /// folded by default; opened, its rows (done, in progress, pending, cancelled), up to 170
    /// high and then scrolling.
    pub(super) fn todo_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let todos = &self.chat.todos;
        if todos.is_empty() {
            return None;
        }
        let progress = todo_progress(todos.clone());
        let title = crate::chat_view::todo_title(&progress);
        let current = progress
            .current
            .and_then(|index| todos.get(index as usize))
            .map(|todo| todo.content.clone());
        let open = !self.todos_folded;
        let rows = todos.iter().filter(|_| open).map(|todo| {
            let state = todo_item_state(todo.status.clone());
            let glyph = match state {
                TodoItemState::Completed => theme::icon("circle-check", 15., theme::muted()).into_any_element(),
                TodoItemState::InProgress => div()
                    .size(px(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(theme::busy_ring(12.))
                    .into_any_element(),
                TodoItemState::Cancelled => theme::icon("circle-x", 15., theme::muted()).into_any_element(),
                TodoItemState::Pending => theme::icon("circle", 15., theme::faint()).into_any_element(),
            };
            let closed = matches!(state, TodoItemState::Completed | TodoItemState::Cancelled);
            div()
                .flex()
                .items_start()
                .gap(px(9.))
                .text_color(if state == TodoItemState::InProgress {
                    theme::text()
                } else {
                    theme::muted()
                })
                .child(div().h(px(18.)).flex().items_center().child(glyph))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(closed, |text| text.line_through())
                        .child(todo.content.clone()),
                )
        });
        Some(
            Self::stack_card("todos")
                .child(
                    Self::stack_header(
                        "todos-header",
                        "list-checks",
                        title.clone(),
                        current.filter(|_| !open),
                        open,
                        format!("To-dos {} of {}", progress.done, progress.total),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.todos_folded = !this.todos_folded;
                        this.remember_soon(cx);
                        cx.notify();
                    })),
                )
                .when(open, |card| {
                    card.child(
                        div()
                            .id("todo-rows")
                            .max_h(px(170.))
                            .overflow_y_scroll()
                            .px(px(14.))
                            .pb(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }

    /// Generated previewable artifacts above the composer as a quiet 24 px strip (no card).
    /// Shows up to the
    /// newest 4 (fewer when narrow) with "+N more" opening a 360 px popover list above the strip.
    pub(super) fn preview_artifacts_row(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = self.shown_preview_chips();
        if shown.is_empty() {
            self.preview_overflow_open = false;
            self.preview_chip_focuses.clear();
            return None;
        }
        let vw = f32::from(self.viewport.width);
        let available_width = if vw <= 0. {
            theme::CONTENT_WIDTH
        } else {
            let mut w = vw - 260.;
            if self.workspace_pane_visible() {
                w -= 420.;
            }
            if self.split.is_some() {
                w *= 0.5;
            }
            w.min(theme::CONTENT_WIDTH) - 40.
        };
        let max_visible = crate::preview_model::strip_chip_limit(available_width);
        let layout = crate::preview_model::preview_strip_layout(shown, max_visible);
        if layout.overflow_count == 0 {
            self.preview_overflow_open = false;
        }
        // Keep focus handles only for what this strip draws (the chips and "+N more").
        self.preview_chip_focuses.retain(|id, _| {
            id == PREVIEW_MORE_FOCUS || layout.visible.iter().any(|item| &item.shown.chip.id == id)
        });
        let key = self.chat.key();
        let pane_visible = self.workspace_pane_visible();
        let reduce_motion = theme::reduce_motion();

        let chips: Vec<AnyElement> = layout
            .visible
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let chip = &item.shown.chip;
                let showing = pane_visible
                    && self
                        .workspace
                        .read(cx)
                        .preview_tab_showing(&key, &chip.target, chip.provenance, cx)
                        .is_some();
                let muted = item.shown.not_forwarded_hint.is_some();
                let tip = item
                    .shown
                    .not_forwarded_hint
                    .clone()
                    .unwrap_or_else(|| chip.target.clone());
                let focus_handle = self
                    .preview_chip_focuses
                    .entry(chip.id.clone())
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone();
                let focused = focus_handle.is_focused(window);
                let hovered = self.preview_chip_hovered.as_deref() == Some(chip.id.as_str());
                let active = hovered || focused;
                let fg = if active || showing {
                    theme::text()
                } else {
                    theme::muted()
                };
                let base_bg = if showing {
                    Some(theme::accent_soft())
                } else if active {
                    Some(theme::hover())
                } else {
                    None
                };
                let (target, label, id) = (chip.target.clone(), chip.label.clone(), chip.id.clone());
                let provenance = chip.provenance;
                let is_fresh = self.chat.fresh_preview_chips.contains(&id);

                let chip_el = div()
                    .id(("preview-artifact", index))
                    .debug_selector(move || format!("preview-artifact-{index}"))
                    .track_focus(&focus_handle)
                    .role(gpui::Role::ListItem)
                    .aria_label(if showing {
                        format!("Close {label} in Preview")
                    } else {
                        format!("Open {label} in Preview")
                    })
                    .aria_selected(showing)
                    .h(px(24.))
                    .pl(px(7.))
                    .pr(if active { px(4.) } else { px(7.) })
                    .rounded(px(7.))
                    .max_w(px(200.))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(12.))
                    .text_color(fg)
                    .cursor_pointer()
                    .when_some(base_bg, |el, bg| el.bg(bg))
                    .when(muted, |el| el.opacity(0.6))
                    .focus_visible(|s| s.border_2().border_color(theme::accent_line()))
                    .tooltip(theme::tooltip(tip))
                    .on_hover(cx.listener({
                        let id = id.clone();
                        move |this, is_hovered: &bool, _, cx| {
                            if *is_hovered {
                                if this.preview_chip_hovered.as_deref() != Some(id.as_str()) {
                                    this.preview_chip_hovered = Some(id.clone());
                                    cx.notify();
                                }
                            } else if this.preview_chip_hovered.as_deref() == Some(id.as_str()) {
                                this.preview_chip_hovered = None;
                                cx.notify();
                            }
                        }
                    }))
                    .on_click(cx.listener({
                        let (target, label) = (target.clone(), label.clone());
                        move |this, _, _, cx| {
                            this.toggle_preview_chip(&target, &label, provenance, cx);
                        }
                    }))
                    .on_key_down(cx.listener({
                        let id = id.clone();
                        // Enter/Space need no handler: GPUI turns them into a click on a
                        // focused element, so handling them here too toggled twice.
                        move |this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "backspace" | "delete") {
                                cx.stop_propagation();
                                this.dismiss_preview_chip(&id, cx);
                            }
                        }
                    }))
                    .child(theme::icon(item.icon, 13., fg))
                    .child(
                        // Folder and name read as one path (no gap), and both may shrink.
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .when_some(item.disambiguator.clone(), |el, dir| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme::faint())
                                        .child(format!("{dir}/")),
                                )
                            })
                            .child(div().flex_1().min_w_0().truncate().child(label.clone())),
                    )
                    .when(active, |el| {
                        let id = id.clone();
                        let label = label.clone();
                        el.child(
                            div()
                                .id(("preview-artifact-dismiss", index))
                                .role(gpui::Role::Button)
                                .aria_label(format!("Remove {label}"))
                                .size(px(16.))
                                .flex_none()
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|button| button.bg(theme::hover()).text_color(theme::text()))
                                .on_mouse_down(MouseButton::Left, theme::keep_press)
                                .tooltip(theme::tooltip("Remove"))
                                .child(theme::icon("x", 11., theme::faint()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.dismiss_preview_chip(&id, cx);
                                })),
                        )
                    })
                    .when(!active && showing, |el| {
                        el.child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(theme::accent())
                                .flex_none(),
                        )
                    });

                if is_fresh && !reduce_motion {
                    let transparent = gpui::Rgba { a: 0., ..theme::accent_soft() };
                    let start_bg = base_bg.unwrap_or(transparent);
                    chip_el
                        .with_animation(
                            SharedString::from(format!("preview-chip-fresh-{id}")),
                            Animation::new(Duration::from_millis(1200))
                                .with_easing(theme::smooth()),
                            move |el, delta| {
                                let glow = if delta < 0.3 {
                                    1.0
                                } else {
                                    (1.0 - (delta - 0.3) / 0.7).clamp(0.0, 1.0)
                                };
                                if glow > 0.01 && !showing {
                                    el.bg(theme::mix(start_bg, theme::accent_soft(), glow))
                                        .text_color(theme::mix(fg, theme::text(), glow))
                                } else {
                                    el
                                }
                            },
                        )
                        .into_any_element()
                } else {
                    chip_el.into_any_element()
                }
            })
            .collect();

        let overflow = (layout.overflow_count > 0).then(|| {
            let count = layout.overflow_count;
            let total = layout.all.len();
            let more_focus = self
                .preview_chip_focuses
                .entry(PREVIEW_MORE_FOCUS.to_owned())
                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone();
            let popover = self.preview_overflow_open.then(|| {
                let rows = layout.all.iter().enumerate().map(|(index, item)| {
                    let chip = &item.shown.chip;
                    let showing = pane_visible
                        && self
                            .workspace
                            .read(cx)
                            .preview_tab_showing(&key, &chip.target, chip.provenance, cx)
                            .is_some();
                    let muted = item.shown.not_forwarded_hint.is_some();
                    let hovered = self.preview_pop_hovered.as_deref() == Some(chip.id.as_str());
                    let (target, label, id) =
                        (chip.target.clone(), chip.label.clone(), chip.id.clone());
                    let provenance = chip.provenance;
                    let folder = item.folder.as_ref().map(|dir| format!("{dir}/"));
                    let tip = item
                        .shown
                        .not_forwarded_hint
                        .clone()
                        .unwrap_or_else(|| chip.target.clone());
                    let icon_color = if showing { theme::text() } else { theme::muted() };
                    div()
                        .id(("preview-overflow-row", index))
                        .tooltip(theme::tooltip(tip))
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(muted, |row| row.opacity(0.6))
                        .hover(|row| row.bg(theme::hover()))
                        .on_hover(cx.listener({
                            let id = id.clone();
                            move |this, is_hovered: &bool, _, cx| {
                                if *is_hovered {
                                    if this.preview_pop_hovered.as_deref() != Some(id.as_str()) {
                                        this.preview_pop_hovered = Some(id.clone());
                                        cx.notify();
                                    }
                                } else if this.preview_pop_hovered.as_deref() == Some(id.as_str()) {
                                    this.preview_pop_hovered = None;
                                    cx.notify();
                                }
                            }
                        }))
                        .on_click(cx.listener({
                            let (target, label) = (target.clone(), label.clone());
                            move |this, _, _, cx| {
                                this.toggle_preview_chip(&target, &label, provenance, cx);
                            }
                        }))
                        .child(theme::icon(item.icon, 13., icon_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(theme::text())
                                        .truncate()
                                        .child(label.clone()),
                                )
                                .when_some(folder, |col, dir| {
                                    col.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme::faint())
                                            .truncate()
                                            .child(dir),
                                    )
                                }),
                        )
                        .when(showing, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(theme::text())
                                    .child("Open"),
                            )
                        })
                        .child(
                            div()
                                .id(("preview-overflow-dismiss", index))
                                .role(gpui::Role::Button)
                                .aria_label(format!("Remove {label}"))
                                .size(px(20.))
                                .flex_none()
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .when(!hovered, |btn| btn.opacity(0.))
                                .hover(|btn| btn.bg(theme::hover()))
                                .on_mouse_down(MouseButton::Left, theme::keep_press)
                                .child(theme::icon("x", 11., theme::faint()))
                                .when(hovered, |btn| {
                                    btn.on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.dismiss_preview_chip(&id, cx);
                                    }))
                                }),
                        )
                });
                let card = div()
                    .id("preview-overflow-popover")
                    .debug_selector(|| "preview-overflow-popover".to_string())
                    // `theme::popover` draws the frame (surface, border, radius, shadow, 4 px
                    // inset); this adds 2 px for the 6 px of the design and no second card.
                    .w_full()
                    .p(px(2.))
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .px(px(8.))
                            .pt(px(6.))
                            .pb(px(8.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .text_color(theme::muted())
                            .child(format!("From this chat · {total}"))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("preview-overflow-clear-all")
                                    .role(gpui::Role::Button)
                                    .cursor_pointer()
                                    .text_color(theme::muted())
                                    .hover(|b| b.text_color(theme::text()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_all_preview_chips(cx);
                                    }))
                                    .child("Clear all"),
                            ),
                    )
                    .child(
                        div()
                            .id("preview-overflow-list")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(rows),
                    );
                theme::popover(
                    self.viewport,
                    gpui::Anchor::BottomLeft,
                    point(px(0.), px(-4.)),
                    div().w(px(360.)).child(card),
                    cx.listener(|this, _, _, cx| {
                        this.preview_overflow_open = false;
                        cx.notify();
                    }),
                )
            });

            div()
                .flex_none()
                .flex()
                .flex_col()
                .children(popover)
                .child(
                    div()
                        .id("preview-artifacts-more")
                        .debug_selector(|| "preview-artifacts-more".to_string())
                        .role(gpui::Role::Button)
                        .aria_label(format!("Show {count} more previews"))
                        .track_focus(&more_focus)
                        .focus_visible(|s| s.border_2().border_color(theme::accent_line()))
                        .h(px(24.))
                        .px(px(7.))
                        .rounded(px(7.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.preview_overflow_open = !this.preview_overflow_open;
                            cx.notify();
                        }))
                        .child(format!("+{count} more")),
                )
        });

        Some(
            div()
                .id("preview-artifacts-strip")
                .debug_selector(|| "preview-artifacts-strip".to_string())
                .role(gpui::Role::List)
                .aria_label("Previews from this chat")
                .h(px(24.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap(px(2.))
                .overflow_hidden()
                .child(
                    div()
                        .flex_none()
                        .mr(px(6.))
                        .text_size(px(11.5))
                        .text_color(theme::faint())
                        .child("Preview"),
                )
                .children(chips)
                .children(overflow)
                .into_any_element(),
        )
    }

    /// The prompts waiting behind the running turn (README §2 "Queue"): "1 queued" and the first
    /// message; opened in place, each with Steer now, Edit and Remove.
    pub(super) fn queue_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let waiting = queued(&self.chat.pending);
        if waiting.is_empty() {
            return None;
        }
        let count = waiting.len();
        let open = self.queue_open;
        let first = waiting.first().map(|row| row.text.clone());
        let button = |id: (&'static str, usize), glyph: &'static str, label: &'static str| {
            theme::icon_button(id, glyph, label, false, true)
                .size(px(30.))
                .rounded(px(8.))
        };
        let rows = waiting.into_iter().filter(|_| open).enumerate().map(|(index, row)| {
            let can_steer = row.controls.iter().any(|c| c == "steer");
            let (steer, edit, remove) = (
                row.admission_id.clone(),
                row.admission_id.clone(),
                row.admission_id.clone(),
            );
            let text = row.text.clone();
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(13.))
                .child(div().flex_1().min_w_0().truncate().child(row.text.clone()))
                .when(can_steer, |line| {
                    line.child(
                        button(("queue-steer", index), "corner-down-right", "Steer now")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.compose(ComposeWork::SteerQueued(steer.clone()), cx);
                            })),
                    )
                })
                .child(
                    button(("queue-edit", index), "pencil", "Edit").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.compose(
                                ComposeWork::Unqueue {
                                    admission: edit.clone(),
                                    edit: Some(text.clone()),
                                },
                                cx,
                            );
                        },
                    )),
                )
                .child(
                    button(("queue-remove", index), "x", "Remove").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.compose(
                                ComposeWork::Unqueue {
                                    admission: remove.clone(),
                                    edit: None,
                                },
                                cx,
                            );
                        },
                    )),
                )
        });
        Some(
            Self::stack_card("queue")
                .child(
                    Self::stack_header(
                        "queue-header",
                        "inbox",
                        crate::chat_view::queue_title(count),
                        first.filter(|_| !open),
                        open,
                        crate::chat_view::queue_title(count),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.queue_open = !this.queue_open;
                        cx.notify();
                    })),
                )
                .when(open, |card| {
                    card.child(
                        div()
                            .pl(px(14.))
                            .pr(px(8.))
                            .pb(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }

    /// Whether the scroll arrow wears its amber dot: one of the open chat's prompts is out of
    /// view (`prompt_arrow_dot`); its card answers it, the toast never does.
    pub(super) fn prompt_arrow_dot(&self) -> bool {
        let prompts = self.chat.transcript.open_prompts();
        !prompts.is_empty()
            && hermes_core::design::prompt_arrow_dot(
                self.chat.transcript.pending_prompt_items(&prompts),
            )
    }

    /// The list notifies this view on scroll. Continue drawing through retraction,
    /// but remove the tab stop and click action as soon as the reader reaches the end.
    pub(super) fn scroll_button(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = !self.chat.transcript.is_empty() && away_from_end(&self.chat.transcript.list);
        if !shown {
            self.chat.transcript.reader_at_end();
        }
        let reduced = theme::reduce_motion();
        let duration = if reduced {
            crate::motion::reduced(crate::motion::MOVE)
        } else {
            crate::motion::MOVE
        };
        let frame = self.chat.scroll_button.frame(
            cx.background_executor().now(),
            shown,
            self.chat.transcript.unseen_rows(),
            Duration::from_millis(duration),
            |t| {
                if reduced {
                    theme::smooth()(t)
                } else {
                    theme::spring()(t)
                }
            },
        )?;
        if frame.animating {
            window.request_animation_frame();
        }
        let unseen = frame.unseen;
        // One of this chat's own prompts is out of view.
        let prompt_dot = self.prompt_arrow_dot();
        let label = match (unseen, prompt_dot) {
            (true, false) => "New messages",
            (false, false) => "Scroll to the newest message",
            (true, true) => "New messages. A request is waiting",
            (false, true) => "Scroll to the newest message. A request is waiting",
        };
        let button = div()
            .relative()
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface_alt())
            .shadow_md()
            .flex()
            .items_center()
            .justify_center();
        let button = if unseen {
            button
                .h(px(34.))
                .pl(px(11.))
                .pr(px(14.))
                .gap(px(6.))
                .rounded_full()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(theme::icon("arrow-down", 14., theme::text()))
                .child(div().min_w_0().truncate().child(label))
        } else {
            button
                .size(px(36.))
                .rounded_full()
                .child(theme::icon("arrow-down", 16., theme::text()))
        };
        let button = button.when(prompt_dot, |button| {
            button.child(
                div()
                    .absolute()
                    .top(px(-2.))
                    .right(px(-2.))
                    .size(px(10.))
                    .rounded_full()
                    .border_2()
                    .border_color(theme::surface_alt())
                    .bg(theme::warning()),
            )
        });
        let button = if shown && frame.progress > 0. {
            button
                .id("scroll-to-bottom")
                .debug_selector(|| "scroll-to-bottom".into())
                .occlude()
                .role(gpui::Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|button| button.bg(theme::selected()))
                .active(|button| button.bg(theme::selected()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chat.transcript.jump_to_latest();
                    cx.notify();
                }))
                .when(!unseen, |button| button.tooltip(theme::tooltip(label)))
                .into_any_element()
        } else {
            button.into_any_element()
        };
        let travel = if reduced {
            0.
        } else {
            36. * (1. - frame.progress)
        };
        Some(
            div()
                .absolute()
                .bottom(gpui::relative(1.))
                // Only the bottom edge clips the slide. Leave the shadow room on the other sides.
                .left(px(-24.))
                .right(px(-24.))
                .px(px(24.))
                .pt(px(24.))
                .overflow_hidden()
                .opacity(frame.progress)
                .child(
                    div()
                        .relative()
                        .top(px(travel))
                        .flex()
                        .justify_center()
                        .child(button),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_levels_read_as_the_phone_apps_name_them() {
        let names: Vec<String> = composer_reasoning_levels()
            .iter()
            .map(|level| effort_label(level))
            .collect();
        let expected = [
            "None",
            "Minimal",
            "Low",
            "Medium",
            "High",
            "Extra high",
            "Max",
        ];
        assert_eq!(names, expected);
        // An unknown level keeps its word.
        assert_eq!(effort_label("ultra"), "Ultra");
    }

    #[gpui::test]
    fn quiet_preview_strip_renders_as_24px_line_and_shows_more_past_four(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::preview_model::{PreviewArtifactChip, PreviewProvenance};

        let clock = cx.executor();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let chips: Vec<PreviewArtifactChip> = (1..=6)
            .map(|i| PreviewArtifactChip {
                id: format!("/srv/proj/page-{i}.html"),
                target: format!("/srv/proj/page-{i}.html"),
                label: format!("page-{i}.html"),
                provenance: PreviewProvenance::File,
            })
            .collect();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut d = Desktop::new(path, Some(window), cx);
            d.requests = tx;
            d.connected = true;
            d.gateway = Some("gw-1".into());
            d.session = Some(("s1".into(), "default".into()));
            d.chat.gateway = "gw-1".into();
            d.chat.id = "s1".into();
            d.chat.profile = "default".into();
            d.chat.preview_artifacts = chips;
            d
        });
        window_cx.run_until_parked();

        let strip = window_cx
            .debug_bounds("preview-artifacts-strip")
            .expect("quiet preview strip laid out");
        assert_eq!(
            strip.size.height,
            px(24.),
            "strip renders as a 24 px line with no card padding or border"
        );
        assert!(
            window_cx.debug_bounds("preview-artifacts-more").is_some(),
            "+N more trigger appears past 4 chips"
        );

        assert!(window_cx.debug_bounds("scroll-to-bottom").is_none());
        view.update(window_cx, |d, cx| {
            for i in 0..50 {
                d.chat.transcript.push_user(format!("History {i}"), &[]);
            }
            cx.notify();
        });
        window_cx.run_until_parked();
        view.update(window_cx, |d, cx| {
            d.chat.transcript.list.scroll_to_reveal_item(0);
            cx.notify();
        });
        window_cx.run_until_parked();
        clock.advance_clock(Duration::from_secs(1));
        view.update(window_cx, |_, cx| cx.notify());
        window_cx.run_until_parked();
        let check_anchor = |cx: &mut gpui::VisualTestContext| {
            let arrow = cx.debug_bounds("scroll-to-bottom").unwrap();
            let surface = cx.debug_bounds("composer-surface").unwrap();
            assert_eq!(arrow.bottom(), surface.top());
        };
        check_anchor(window_cx);
        assert_eq!(window_cx.debug_bounds("preview-artifacts-strip"), Some(strip));

        // Dropping down to 3 chips removes the +N more trigger.
        view.update(window_cx, |d, cx| {
            d.chat.preview_artifacts.truncate(3);
            cx.notify();
        });
        window_cx.run_until_parked();
        assert!(window_cx.debug_bounds("preview-artifacts-strip").is_some());
        assert!(
            window_cx.debug_bounds("preview-artifacts-more").is_none(),
            "+N more disappears at 4 or fewer chips"
        );
        view.update(window_cx, |d, cx| {
            d.chat.preview_artifacts.clear();
            d.notice = "This request changed. Review it again.".repeat(3);
            cx.notify();
        });
        window_cx.run_until_parked();
        check_anchor(window_cx);
        let notice = window_cx.debug_bounds("notice-text").unwrap();
        let arrow = window_cx.debug_bounds("scroll-to-bottom").unwrap();
        assert!(notice.right() <= arrow.left());
    }
}

impl Desktop {
    pub(super) fn toggle_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_pick_options() {
            return;
        }
        self.model_open = !self.model_open;
        self.effort_open = false;
        if self.model_open {
            self.compose(ComposeWork::Models, cx);
            // Return belongs to the search now.
            self.completions.clear();
            self.model_search.update(cx, |input, cx| {
                input.restore_draft(String::new(), cx);
                window.focus(&input.focus_handle(cx), cx);
            });
        }
        cx.notify();
    }
}
