//! The Bots tab: the connected gateway's bots, pinned ones first and hidden ones folded away,
//! each opening its one chat; the bot form (new or edit: name, look, model, tools); each
//! bot's actions and routines; unread marks; and `@` mentions of bots in the composer. Order,
//! names, looks, picks and mention rules come from the core's `bots` module.

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, Focusable, MouseButton, SharedString, Window, div,
    prelude::*, px, rgb,
};
use hermes_core::{
    BotCapabilityKind, BotCapabilityPicks, BotMetaPatch, ModelOptions, ProfileDetails, RosterBot,
    RoutineAction, RoutineJob, bot_capability_picks_from_details, bot_capability_picks_set,
    bot_capability_picks_visible_toolsets, bot_display_name, bot_handle_for_bot,
    bot_mention_completions, bot_middleware, bot_roster_ordered, bot_routine_active,
    bot_routine_issue, bot_subtitle, routine_jobs_for_bot, routine_title,
};

use super::{
    Confirm, Desktop, item,
    sidebar::{heading, muted},
};
use crate::{
    bots::{BotWork, Look},
    chat_open::{BotTap, Held, Reopen},
    composer::{Composer, ComposerEvent},
    gateway::Request,
    row_scroll, theme,
};

/// The bot form: a new bot, or the named one being edited.
#[derive(Clone, Default)]
pub struct BotForm {
    pub instructions_open: bool,
    pub switching_gateway: bool,
    pub editing: Option<String>,
    /// The bot's details (or, for a new bot, the default profile's tool picks) are loading.
    pub loading: bool,
    /// What the edited bot had, so only changes are written: description, SOUL.
    pub original: (String, String),
    pub model: Option<(String, String)>,
    pub original_model: Option<(String, String)>,
    pub picks: Option<BotCapabilityPicks>,
    pub look: Look,
    pub original_look: Look,
    pub models_open: bool,
    pub tools_open: bool,
    /// The gateway's question before it switches to an expensive model.
    pub confirm: Option<String>,
}

/// The text inputs of the bot form.
pub struct BotInputs {
    pub name: Entity<Composer>,
    pub description: Entity<Composer>,
    pub soul: Entity<Composer>,
}

impl BotInputs {
    pub fn new(cx: &mut Context<Desktop>) -> (Self, Vec<gpui::Subscription>) {
        let input = |placeholder: &'static str, cx: &mut Context<Desktop>| {
            cx.new(|cx| {
                let mut input = Composer::new(cx);
                input.set_placeholder(placeholder);
                input
            })
        };
        let inputs = Self {
            name: input("Name, e.g. Research Buddy", cx),
            description: input("What this bot does (optional)", cx),
            soul: input(
                "Its instructions (optional; Shift-Return for a new line)",
                cx,
            ),
        };
        // The instructions take several lines, so Return there does not save.
        inputs
            .soul
            .update(cx, |input, _| input.submit_enabled = false);
        let mut subscriptions: Vec<_> = [&inputs.name, &inputs.description]
            .into_iter()
            .map(|entity| {
                cx.subscribe(entity, |this, input, ComposerEvent::Submit(text), cx| {
                    // Return clears an input before its Submit arrives: put the text back.
                    input.update(cx, |input, cx| input.restore_draft(text.clone(), cx));
                    this.submit_bot_form(false, cx);
                })
            })
            .collect();
        for input in [&inputs.name, &inputs.description] {
            subscriptions.push(cx.observe(input, |_, _, cx| cx.notify()));
        }
        (inputs, subscriptions)
    }

    fn text(entity: &Entity<Composer>, cx: &Context<Desktop>) -> String {
        entity.read(cx).content.clone()
    }

    fn set(entity: &Entity<Composer>, text: String, cx: &mut Context<Desktop>) {
        entity.update(cx, |input, cx| input.restore_draft(text, cx));
    }
}

fn small(id: impl Into<gpui::ElementId>, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    item(id, label.into(), false, enabled).text_xs()
}

impl Desktop {
    /// The roster as the core orders it: pinned first, then by recent activity.
    pub(super) fn roster_rows(&self) -> Vec<RosterBot> {
        let (Some(gateway), Some(Ok(roster))) = (&self.gateway, &self.bots) else {
            return Vec::new();
        };
        let name = self
            .gateways
            .iter()
            .find(|config| &config.id == gateway)
            .map(|config| config.name.clone())
            .unwrap_or_default();
        bot_roster_ordered(
            roster
                .profiles
                .iter()
                .map(|profile| RosterBot {
                    gateway_id: gateway.clone(),
                    gateway_name: name.clone(),
                    profile: profile.clone(),
                    hermes_handle_taken: false,
                    reachable: true,
                })
                .collect(),
        )
    }

    pub(super) fn request_bots(&mut self, cx: &mut Context<Self>) {
        if self.send(Request::Bots, cx) {
            self.bots = None;
        }
    }

    /// The timer's re-read: the roster (and the open routines) without clearing what shows.
    pub(super) fn poll_bots(&mut self, cx: &mut Context<Self>) {
        if !self.connected || !self.can_switch() || self.bot_busy {
            return;
        }
        if self.bots.is_some() {
            self.send(Request::Bots, cx);
        }
        if self.bots_sheet_open
            && let Some(name) = self.routines_open.clone()
        {
            self.send(Request::Routines(name), cx);
        }
    }

    /// A new roster: mark bots whose chat moved since last seen.
    pub(super) fn bots_received(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.bot_form
            && form.switching_gateway
        {
            form.switching_gateway = false;
            self.send(Request::BotDetails("default".into()), cx);
            self.send(Request::BotModels(None), cx);
        }
        let rows = self.roster_rows();
        for bot in &rows {
            let name = bot.name().to_owned();
            let activity = bot.activity_ms();
            let showing = self.showing_bot_chat(bot);
            match self.bot_seen.get(&name) {
                Some(&seen) if activity > seen && !showing => {
                    self.bot_unread.insert(name);
                }
                Some(_) if showing => {
                    self.bot_seen.insert(name.clone(), activity);
                    self.bot_unread.remove(&name);
                }
                Some(_) => {}
                None => {
                    self.bot_seen.insert(name, activity);
                }
            }
        }
    }

    pub(super) fn showing_bot_chat(&self, bot: &RosterBot) -> bool {
        self.session
            .as_ref()
            .is_some_and(|(id, profile)| profile == bot.name() && bot.canonical_ids().contains(id))
    }

    /// The bot whose canonical chat is currently open in the main pane, if any.
    pub(super) fn active_bot(&self) -> Option<RosterBot> {
        self.roster_rows()
            .into_iter()
            .find(|bot| self.showing_bot_chat(bot))
    }

    /// The open chat is a bot's one chat.
    fn on_bot_chat(&self) -> bool {
        self.active_bot().is_some()
    }

    /// Live status flags for a bot in the avatar row or chat header.
    pub(super) fn bot_row_status(&self, bot: &RosterBot) -> hermes_core::BotRowStatus {
        let open = self.showing_bot_chat(bot);
        let mut working = false;
        let mut needs_you = false;
        let mut chat_unread = false;
        let mut error = false;
        if let Some(gateway) = &self.gateway {
            for id in bot.canonical_ids() {
                if let Some(chat) = self.chat_for(&(gateway.clone(), id)) {
                    error |= chat.transcript.ends_in_error();
                    if chat.streaming {
                        working = true;
                    }
                    if chat.transcript.waiting() > 0 {
                        needs_you = true;
                    }
                    if chat.unread {
                        chat_unread = true;
                    }
                }
            }
        }
        let unread = !open && (self.bot_unread.contains(bot.name()) || chat_unread);
        hermes_core::BotRowStatus {
            open,
            working,
            unread,
            needs_you,
            error,
            activity_ms: bot.activity_ms() as i64,
        }
    }

    pub(super) fn open_all_bots(&mut self, cx: &mut Context<Self>) {
        self.bots_sheet_open = true;
        if self.connected {
            if self.bots.is_none() {
                self.request_bots(cx);
            }
            self.request_groups(cx);
        }
        cx.notify();
    }

    pub(super) fn close_all_bots(&mut self, cx: &mut Context<Self>) {
        self.bots_sheet_open = false;
        self.bot_chats = None;
        self.bot_form = None;
        self.bot_menu = None;
        self.routines_open = None;
        cx.notify();
    }

    fn can_edit_bots(&self) -> bool {
        self.can_edit() && !self.bot_busy
    }

    fn run_bot(&mut self, work: BotWork, cx: &mut Context<Self>) {
        if self.can_edit_bots() && self.send(Request::Bot(work), cx) {
            self.bot_busy = true;
            cx.notify();
        }
    }

    pub(super) fn delete_bot(&mut self, name: String, cx: &mut Context<Self>) {
        self.deleting_bot = Some(name.clone());
        self.run_bot(BotWork::Delete { name }, cx);
    }

    pub(super) fn remove_routine(&mut self, name: String, job: String, cx: &mut Context<Self>) {
        self.routine_action(name, job, RoutineAction::Remove, cx);
    }

    fn routine_action(
        &mut self,
        name: String,
        job: String,
        action: RoutineAction,
        cx: &mut Context<Self>,
    ) {
        if self.can_edit_bots() && self.send(Request::RoutineAction { name, job, action }, cx) {
            self.bot_busy = true;
            cx.notify();
        }
    }

    pub(super) fn open_bot_chat(&mut self, bot: &RosterBot, cx: &mut Context<Self>) {
        self.bot_seen
            .insert(bot.name().to_owned(), bot.activity_ms());
        self.bot_unread.remove(bot.name());
        let known = bot.profile.canonical_session.as_ref();
        // §3o.B round 2: the tap switches to the bot's chat in the same frame, whatever the
        // gateway answers later: the chat itself when it is loaded here, its kept copy (else the
        // grey shapes), or the grey shapes under the bot's name when there is no chat to show
        // yet. A chat held under another profile is not shown as the bot's (the profile guard).
        let key = crate::chat_open::bot_preview_id(known)
            .map(|id| (bot.gateway_id.clone(), id.to_owned()))
            .filter(|key| self.gateway.as_ref() == Some(&key.0));
        let held = match key.as_ref().and_then(|key| self.chat_for(key)) {
            None => Held::No,
            Some(chat) if chat.profile != bot.name() => Held::OtherProfile,
            Some(chat) if chat.stale => Held::Stale,
            Some(_) => Held::Fresh,
        };
        let tap = crate::chat_open::bot_tap(key.as_ref().map(|key| key.1.as_str()), held);
        let canonical = known.map(|s| s.id.clone());
        let reopen = Reopen::Bot {
            name: bot.name().to_owned(),
            canonical: canonical.clone(),
        };
        // Shown before the request leaves, so the worker follows the bot's chat it opens.
        if let (BotTap::Loaded(_), Some(key)) = (&tap, &key)
            && !self.shows(key)
        {
            self.leave_active_draft(cx);
            self.unpark(key, cx);
        }
        self.open(
            Request::OpenBot {
                name: bot.name().to_owned(),
                canonical,
            },
            cx,
        );
        // Only once the request left: a chat on its way with nothing coming would never end.
        if !self.busy {
            return;
        }
        self.close_group(cx);
        self.close_kanban(cx);
        self.completions.clear();
        let name: SharedString = bot_display_name(bot.clone(), false).into();
        match (tap, key) {
            (BotTap::Loaded(_), Some(_)) => self.begin_opening_in_place(Some(reopen), cx),
            (BotTap::Known(_), Some(key)) => {
                let title = known
                    .and_then(|s| s.title.clone())
                    .filter(|title| !title.trim().is_empty())
                    .map(SharedString::from)
                    .unwrap_or_else(|| self.title_of(&key));
                self.begin_opening(key, title, Some(reopen), cx);
            }
            _ => {
                let key = (bot.gateway_id.clone(), super::tabs::UNNAMED.to_owned());
                self.begin_placeholder(key, name, Some(reopen), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn open_bot_form(
        &mut self,
        bot: Option<&RosterBot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.bots_sheet_open = true;
        let meta = bot.and_then(|bot| bot.meta().cloned()).unwrap_or_default();
        for (entity, text) in [
            (self.bot_inputs.name.clone(), String::new()),
            (self.bot_inputs.description.clone(), String::new()),
            (self.bot_inputs.soul.clone(), String::new()),
        ] {
            BotInputs::set(&entity, text, cx);
        }
        let editing = bot.map(|bot| bot.name().to_owned());
        // A new bot's tool picks start from the default profile, as desktop's dialog does.
        let described = editing.clone().unwrap_or_else(|| "default".into());
        self.send(Request::BotDetails(described), cx);
        self.send(Request::BotModels(editing.clone()), cx);
        self.bot_models = None;
        let look = Look {
            color: meta.color.and_then(hermes_core::bot_preset_color),
            shape: meta.shape.and_then(hermes_core::bot_shape_pick),
        };
        self.bot_form = Some(BotForm {
            loading: true,
            original: (String::new(), String::new()),
            look: look.clone(),
            original_look: look,
            editing,
            ..Default::default()
        });
        let focus = if bot.is_some() {
            &self.bot_inputs.description
        } else {
            &self.bot_inputs.name
        };
        window.focus(&focus.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn bot_details(
        &mut self,
        name: String,
        result: Result<ProfileDetails, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self
            .bot_form
            .as_mut()
            .filter(|form| form.loading && form.editing.as_deref().unwrap_or("default") == name)
        else {
            return;
        };
        form.loading = false;
        let details = match result {
            Ok(details) => details,
            Err(_) if form.editing.is_none() => return,
            Err(error) => {
                self.bot_form = None;
                self.notice = format!("Could not read the bot: {error}");
                return;
            }
        };
        form.picks = Some(bot_capability_picks_from_details(details.clone()));
        if form.editing.is_some() {
            form.original.0 = details.description.clone();
            form.original.1 = details.soul.clone();
            if !details.model.is_empty() {
                form.model = Some((details.model_provider.clone(), details.model.clone()));
                form.original_model = form.model.clone();
            }
            BotInputs::set(
                &self.bot_inputs.description.clone(),
                details.description,
                cx,
            );
            BotInputs::set(&self.bot_inputs.soul.clone(), details.soul, cx);
        }
    }

    pub(super) fn bot_models_received(&mut self, result: Result<ModelOptions, String>) {
        if self.bot_form.is_some() {
            self.bot_models = Some(result);
        }
    }

    pub(super) fn submit_bot_form(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(form) = self.bot_form.clone() else {
            return;
        };
        if form.loading {
            return;
        }
        let description = BotInputs::text(&self.bot_inputs.description, cx);
        let soul = BotInputs::text(&self.bot_inputs.soul, cx);
        let work = match form.editing {
            None => {
                let name = BotInputs::text(&self.bot_inputs.name, cx);
                if name.trim().is_empty() {
                    self.notice = "Give the bot a name.".into();
                    cx.notify();
                    return;
                }
                BotWork::Create {
                    name,
                    description,
                    soul,
                    model: form.model,
                    picks: form.picks,
                    look: form.look,
                }
            }
            Some(name) => {
                let (old_description, old_soul) = form.original;
                let changed = |new: String, old: String| (new.trim() != old.trim()).then_some(new);
                let description = changed(description, old_description);
                let soul = changed(soul, old_soul);
                // profiles.configure cannot clear a model: "Gateway default" is offered only when
                // the bot has none, so `None` here never asks to clear one.
                let model = (form.model != form.original_model)
                    .then_some(form.model)
                    .flatten();
                let picks = form
                    .picks
                    .filter(|picks| hermes_core::bot_capability_picks_is_dirty(picks.clone()));
                let look = crate::bots::LookChange::between(&form.original_look, &form.look);
                if description.is_none()
                    && soul.is_none()
                    && model.is_none()
                    && picks.is_none()
                    && look.is_none()
                {
                    self.bot_form = None;
                    cx.notify();
                    return;
                }
                BotWork::Save {
                    name,
                    description,
                    soul,
                    model,
                    confirm: confirmed,
                    picks,
                    look,
                }
            }
        };
        if let Some(form) = &mut self.bot_form {
            form.confirm = None;
        }
        self.run_bot(work, cx);
    }

    /// Presentation ownership includes ordinary sessions. It does not change canonical-chat behavior.
    pub(super) fn owner_spec(&self, gateway: &str, profile: &str) -> crate::bot_mark::BotMarkSpec {
        let name = if profile.is_empty() {
            "default"
        } else {
            profile
        };
        let bot = self
            .roster_rows()
            .into_iter()
            .find(|bot| bot.gateway_id == gateway && bot.name() == name)
            .unwrap_or_else(|| RosterBot {
                gateway_id: gateway.into(),
                gateway_name: String::new(),
                profile: hermes_core::bot_titled_profile(name.into(), String::new()),
                hermes_handle_taken: false,
                reachable: true,
            });
        self.bot_mark_spec(&bot, None)
    }

    pub(super) fn bot_mark_spec(
        &self,
        bot: &RosterBot,
        look: Option<&Look>,
    ) -> crate::bot_mark::BotMarkSpec {
        let mut bot = bot.clone();
        if let Some(look) = look {
            let mut meta = bot.profile.bot_meta.clone().unwrap_or_default();
            meta.color = look.color.clone();
            meta.shape = look.shape.clone();
            meta.custom |= meta.color.is_some() || meta.shape.is_some();
            bot.profile.bot_meta = Some(meta);
        }
        let status = if look.is_some() {
            Default::default()
        } else {
            self.bot_row_status(&bot)
        };
        crate::bot_mark::BotMarkSpec::from_bot(&bot, status, self.face_clock.clone())
    }

    fn bot_form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.bot_form.as_ref()?;
        let can_save = self.can_edit_bots() && !form.loading;
        let field = |label: &'static str, input: Entity<Composer>| {
            div().flex().flex_col().gap_1().child(muted(label)).child(
                div()
                    .px_2()
                    .rounded_md()
                    .border_1()
                    .border_color(crate::theme::border())
                    .bg(crate::theme::surface())
                    .child(input),
            )
        };
        let preview_bot = form
            .editing
            .as_ref()
            .and_then(|name| {
                self.roster_rows()
                    .into_iter()
                    .find(|bot| bot.name() == name)
            })
            .unwrap_or_else(|| RosterBot {
                gateway_id: self.gateway.clone().unwrap_or_default(),
                gateway_name: String::new(),
                profile: hermes_core::bot_titled_profile(
                    hermes_core::bot_profile_slug(BotInputs::text(&self.bot_inputs.name, cx)),
                    BotInputs::text(&self.bot_inputs.name, cx).trim().to_owned(),
                ),
                hermes_handle_taken: false,
                reachable: true,
            });
        let title = match &form.editing {
            None => "New bot".to_owned(),
            Some(_) => format!("Edit {}", hermes_core::bot_display_name(preview_bot.clone(), false)),
        };
        use hermes_core::design::bot_mark_palette::PRESETS;
        let look = &form.look;
        let name = preview_bot.name();
        let preview = crate::bot_mark::bot_mark(self.bot_mark_spec(&preview_bot, Some(look)), 96.);
        let shape = look.shape.clone().unwrap_or_else(|| {
            if name == "default" {
                "circle".into()
            } else {
                hermes_core::bot_default_shape(name.into())
            }
        });
        let color = look
            .color
            .clone()
            .unwrap_or_else(|| hermes_core::bot_auto_color(name.into()));
        let colour = if look.color.is_none() && name == "default" {
            "Hermes"
        } else {
            PRESETS
                .iter()
                .find(|p| p.a == color)
                .map_or("Auto", |p| p.name)
        };
        let section = |label: &'static str, auto: bool, value: &str| {
            div()
                .flex()
                .justify_between()
                .child(label)
                .child(muted(format!(
                    "{}{}",
                    if auto { "Auto · " } else { "" },
                    value
                )))
        };
        let shapes = std::iter::once(None)
            .chain(hermes_core::BOT_AVATAR_SHAPES.iter().copied().map(Some))
            .enumerate()
            .map(|(i, pick)| {
                let chosen = look.shape.as_deref() == pick;
                let mut spec = self.bot_mark_spec(
                    &preview_bot,
                    Some(&Look {
                        color: look.color.clone(),
                        shape: pick.map(str::to_owned),
                    }),
                );
                spec.key = format!("editor/{i}/{}", spec.key).into();
                div()
                    .id(("bot-shape", i))
                    .aria_label(pick.unwrap_or("Auto"))
                    .aria_selected(chosen)
                    .size(px(44.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(if chosen {
                        crate::theme::text()
                    } else {
                        crate::theme::border()
                    })
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .child(if pick.is_some() {
                        crate::bot_mark::bot_mark(spec, 34.)
                    } else {
                        muted("Auto").into_any_element()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.bot_form {
                            form.look.shape = pick.map(str::to_owned);
                        }
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let swatches = std::iter::once(None)
            .chain(PRESETS.into_iter().map(Some))
            .enumerate()
            .map(|(i, pick)| {
                let chosen = look.color.as_deref() == pick.map(|p| p.a);
                div()
                    .id(("bot-colour", i))
                    .aria_label(pick.map_or("Auto", |p| p.name))
                    .aria_selected(chosen)
                    .size(px(36.))
                    .rounded_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .cursor_pointer()
                    .when(chosen, |d| d.border_2().border_color(crate::theme::text()))
                    .child(if let Some(p) = pick {
                        div()
                            .size(px(28.))
                            .rounded_full()
                            .bg(rgb(p.color()))
                            .into_any_element()
                    } else {
                        muted("Auto").into_any_element()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.bot_form {
                            form.look.color = pick.map(|p| p.a.into());
                        }
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let gateway = self
            .gateways
            .iter()
            .find(|g| self.gateway.as_ref() == Some(&g.id))
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let description = BotInputs::text(&self.bot_inputs.description, cx);
        let role = if description.trim().is_empty() {
            format!("New bot on {gateway}")
        } else {
            description
        };
        let model_label = form
            .model
            .as_ref()
            .map(|(_, m)| m.as_str())
            .unwrap_or("Gateway default");
        let models = form.models_open.then(|| {
            crate::theme::popover(
                self.viewport,
                gpui::Anchor::BottomRight,
                gpui::point(px(0.), px(-4.)),
                div().w(px(340.)).child(self.model_list(form, cx)),
                cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.bot_form {
                        form.models_open = false;
                    }
                    cx.notify();
                }),
            )
        });
        let counts = form
            .picks
            .as_ref()
            .map(|p| {
                format!(
                    "{} skills · {} tools · {} MCP",
                    p.skills.iter().filter(|v| v.enabled).count(),
                    bot_capability_picks_visible_toolsets(p.clone())
                        .iter()
                        .filter(|v| v.enabled)
                        .count(),
                    p.mcp.iter().filter(|v| v.enabled).count()
                )
            })
            .unwrap_or_default();
        let confirm = form.confirm.clone().map(|message| {
            let target = form
                .model
                .as_ref()
                .map(|(_, model)| model.as_str())
                .unwrap_or("");
            let notice = hermes_core::design::model_switch_notice(message, target.into());
            crate::theme::model_switch_notice_card(
                "bot-model-confirm",
                &notice,
                true,
                cx.listener(|this, _, _, cx| {
                    if let Some(form) = &mut this.bot_form {
                        form.confirm = None;
                    }
                    cx.notify();
                }),
                cx.listener(|this, _, _, cx| this.submit_bot_form(true, cx)),
            )
        });
        let page = if form.tools_open {
            "Capabilities"
        } else if form.instructions_open {
            "Instructions"
        } else {
            ""
        };
        let body = div()
            .id("bot-editor-body")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2();
        let body =
            if form.tools_open {
                body.child(self.tool_picks(form, cx))
            } else if form.instructions_open {
                body.child(field("SOUL.md", self.bot_inputs.soul.clone()))
            } else {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(preview)
                        .child(heading(if name.is_empty() {
                            "New bot".to_owned()
                        } else {
                            hermes_core::bot_display_name(preview_bot.clone(), false)
                        }))
                        .child(muted(role).truncate()),
                )
                .child(section(
                    "Shape",
                    look.shape.is_none(),
                    &hermes_core::bot_title_case(shape),
                ))
                .child(div().flex().justify_between().flex_wrap().children(shapes))
                .child(section("Colour", look.color.is_none(), colour))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .flex_wrap()
                        .children(swatches),
                )
                .when(form.editing.is_none() && self.gateways.len() > 1, |body| {
                    body.child(div().flex().flex_wrap().gap_1().children(
                        self.gateways.iter().enumerate().map(|(i, g)| {
                            let id = g.id.clone();
                            let selected = self.gateway.as_ref() == Some(&id);
                            let enabled = !g.paused && !selected && !self.busy && !self.bot_busy;
                            item(("bot-gateway", i), g.name.clone(), selected, enabled)
                                .text_xs()
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(move |this, _, _, cx| {
                                        let draft = this.bot_form.take();
                                        this.connect_gateway(id.clone(), false, cx);
                                        this.bots_sheet_open = true;
                                        this.bot_form = draft;
                                        if this.gateway.as_ref() == Some(&id)
                                            && let Some(form) = &mut this.bot_form
                                        {
                                            form.switching_gateway = true;
                                            form.loading = true;
                                            form.model = None;
                                            form.picks = None;
                                            this.bot_models = None;
                                        }
                                        cx.notify();
                                    }))
                                })
                        }),
                    ))
                })
                .child(if let Some(fixed) = &form.editing {
                    div()
                        .flex()
                        .gap_2()
                        .child(muted("Name"))
                        .child(hermes_core::bot_display_name(preview_bot.clone(), false))
                        .child(muted(format!("(@{fixed})")))
                } else {
                    field("Name", self.bot_inputs.name.clone())
                })
                .child(field("Description", self.bot_inputs.description.clone()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(12.))
                        .bg(crate::theme::surface())
                        .p_2()
                        .child(
                            small("bot-instructions", "Instructions    SOUL.md    ›", true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = &mut this.bot_form {
                                        form.instructions_open = true;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            small("bot-tools", &format!("Capabilities    {counts}    ›"), true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = &mut this.bot_form {
                                        form.tools_open = true;
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            small("bot-model", &format!("Model    {model_label}    ▾"), true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = &mut this.bot_form {
                                        form.models_open = !form.models_open;
                                    }
                                    cx.notify();
                                })),
                        )
                        .children(models),
                )
            };
        Some(
            div()
                .id("bot-editor")
                .w(px(584.))
                .max_w_full()
                .max_h(px(780.).min((self.viewport.height - px(36.)).max(px(240.))))
                .rounded(px(18.))
                .bg(crate::theme::sidebar())
                .shadow_lg()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_3()
                        .flex_none()
                        .when(!page.is_empty(), |d| {
                            d.child(
                                small("bot-editor-back", "‹ Back", true).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(form) = &mut this.bot_form {
                                            form.instructions_open = false;
                                            form.tools_open = false;
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .child(heading(if page.is_empty() {
                            title
                        } else {
                            page.to_owned()
                        })),
                )
                .child(body)
                .children(confirm)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .gap_2()
                        .items_center()
                        .p_3()
                        .border_t_1()
                        .border_color(crate::theme::border())
                        .child(
                            muted(if form.loading {
                                "Loading…".to_string()
                            } else if !self.notice.is_empty() {
                                self.notice.clone()
                            } else {
                                format!("On {gateway}")
                            })
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                        )
                        .child(small("bot-cancel", "Cancel", true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.bot_form = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            item(
                                "bot-save",
                                if form.editing.is_some() {
                                    "Save"
                                } else {
                                    "Create"
                                }
                                .into(),
                                true,
                                can_save,
                            )
                            .when(can_save, |b| {
                                b.on_click(
                                    cx.listener(|this, _, _, cx| this.submit_bot_form(false, cx)),
                                )
                            }),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The gateway's models, by provider, for the bot form.
    fn model_list(&self, form: &BotForm, cx: &mut Context<Self>) -> AnyElement {
        let options = match &self.bot_models {
            None => return muted("Loading models…").into_any_element(),
            Some(Err(error)) => return muted(error.clone()).into_any_element(),
            Some(Ok(options)) => options,
        };
        // An edited bot that has a model cannot go back to the gateway's default (see submit).
        let can_default = form.editing.is_none() || form.original_model.is_none();
        let mut rows = vec![
            small(
                "bot-model-default",
                &format!(
                    "{}Gateway default ({})",
                    if form.model.is_none() { "✓ " } else { "" },
                    options.model.as_deref().unwrap_or("Auto")
                ),
                can_default,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !can_default {
                    return;
                }
                if let Some(form) = &mut this.bot_form {
                    form.model = None;
                    form.models_open = false;
                }
                cx.notify();
            }))
            .into_any_element(),
        ];
        let mut index: usize = 0;
        for provider in &options.providers {
            let label = if provider.name.is_empty() {
                provider.slug.clone()
            } else {
                provider.name.clone()
            };
            rows.push(muted(label).pt_1().into_any_element());
            if let Some(warning) = &provider.warning {
                rows.push(muted(warning.clone()).into_any_element());
            }
            for model in &provider.models {
                let pick = (provider.slug.clone(), model.clone());
                let chosen = form.model.as_ref() == Some(&pick);
                index += 1;
                rows.push(
                    item(
                        ("bot-model-option", index),
                        if chosen {
                            format!("✓ {model}")
                        } else {
                            model.clone()
                        },
                        chosen,
                        true,
                    )
                    .text_xs()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.bot_form {
                            form.model = Some(pick.clone());
                            form.models_open = false;
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        }
        div()
            .id("bot-models")
            .max_h(px(220.))
            .overflow_y_scroll()
            .pl_2()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }

    /// The skills, toolsets and MCP servers a bot has on, as toggles.
    fn tool_picks(&self, form: &BotForm, cx: &mut Context<Self>) -> AnyElement {
        let Some(picks) = &form.picks else {
            return muted("Loading…").into_any_element();
        };
        let mut rows = Vec::new();
        let mut index: usize = 0;
        for (title, kind, list) in [
            ("Skills", BotCapabilityKind::Skills, picks.skills.clone()),
            (
                "Toolsets",
                BotCapabilityKind::Toolsets,
                bot_capability_picks_visible_toolsets(picks.clone()),
            ),
            ("MCP servers", BotCapabilityKind::Mcp, picks.mcp.clone()),
        ] {
            rows.push(muted(title).pt_1().into_any_element());
            if list.is_empty() {
                rows.push(muted("None.").into_any_element());
            }
            for pick in list {
                index += 1;
                let label = format!(
                    "{} {}",
                    if pick.enabled { "☑" } else { "☐" },
                    if pick.label.is_empty() {
                        &pick.name
                    } else {
                        &pick.label
                    }
                );
                let (name, enabled) = (pick.name.clone(), pick.enabled);
                rows.push(
                    small(("bot-pick", index), &label, true)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = &mut this.bot_form
                                && let Some(picks) = form.picks.take()
                            {
                                form.picks = Some(bot_capability_picks_set(
                                    picks,
                                    kind,
                                    name.clone(),
                                    !enabled,
                                ));
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
        div()
            .id("bot-picks")
            .max_h(px(260.))
            .overflow_y_scroll()
            .pl_2()
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }

    pub(super) fn animate_bots_page(&mut self, window: &Window, cx: &Context<Self>) {
        let Some((start, from, to)) = self.bots_page else { return };
        let elapsed = cx.background_executor().now().duration_since(start);
        let t = elapsed.as_secs_f32() * 1000. / theme::QUICK as f32;
        let offset = if t >= 1. || theme::reduce_motion() {
            self.bots_page = None;
            to
        } else {
            window.request_animation_frame();
            from + (to - from) * theme::smooth()(t)
        };
        self.bots_row_scroll.set_offset(gpui::point(px(-offset), px(0.)));
    }

    fn bots_chevron(&self, right: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(if right { "bots-next" } else { "bots-previous" })
            .role(gpui::Role::Button)
            .aria_label(if right { "Next bots" } else { "Previous bots" })
            .absolute()
            .top(px(18.))
            .when_else(right, |b| b.right_0(), |b| b.left_0())
            .invisible()
            .group_hover("bots-strip", |b| b.visible())
            .size(px(22.))
            .rounded_full()
            .bg(theme::surface())
            .shadow_sm()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .block_mouse_except_scroll()
            .child(theme::icon("chevron-right", 14., theme::text()).with_transformation(
                gpui::Transformation::rotate(gpui::percentage(if right { 0. } else { 0.5 })),
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                let handle = &this.bots_row_scroll;
                let from = -f32::from(handle.offset().x);
                let to = row_scroll::page(from, handle.max_offset().x.into(), right);
                this.bots_page = Some((cx.background_executor().now(), from, to));
                cx.notify();
            }))
            .into_any_element()
    }

    /// The horizontal bot avatar row rendered at the top of the Chats sidebar tab.
    pub(super) fn chats_bots_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !self.connected {
            return Vec::new();
        }
        let rows = self.roster_rows();
        let visible =
            hermes_core::visible_bot_row_bots(rows, self.gateway.iter().cloned().collect());
        let show_row = hermes_core::should_show_bot_row(visible.clone());
        let can_edit = self.can_edit_bots();
        let dragging = self.bots_drag.is_some_and(|d| d.dragging);
        let can_open = self.connected && self.can_switch();

        let header = div()
            .pt(px(4.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.5))
            .line_height(px(16.))
            .text_color(crate::theme::muted())
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Bots"))
            .child(div().flex_1())
            .when(!show_row && can_edit, |row| {
                row.child(
                    div()
                        .id("bots-row-new-link")
                        .cursor_pointer()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .hover(|el| el.text_color(crate::theme::text()))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_bot_form(None, window, cx)),
                        )
                        .child("+ New"),
                )
            })
            .child(
                div()
                    .id("bots-see-all")
                    .cursor_pointer()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .hover(|el| el.text_color(crate::theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.open_all_bots(cx)))
                    .child("See all"),
            )
            .into_any_element();

        let mut out = vec![header];
        if !show_row {
            return out;
        }

        let mut cells: Vec<AnyElement> = visible
            .into_iter()
            .map(|bot| {
                let id = bot.id();
                let status = self.bot_row_status(&bot);
                let label = bot_display_name(bot.clone(), false);
                let spec = self.bot_mark_spec(&bot, None);
                let ball = crate::bot_mark::bot_ball_with_status(
                    spec,
                    42.,
                    status,
                    crate::theme::sidebar(),
                );
                let open_bot = bot.clone();
                let menu_bot = bot.clone();
                let key_bot = bot.clone();
                div()
                    .id(SharedString::from(format!("bot-ball/{id}")))
                    .w(px(50.))
                    .flex_none()
                    .focusable()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(7.))
                    .when(can_open, |cell| {
                        cell.when_else(dragging, |c| c.cursor_grabbing(), |c| c.cursor_pointer())
                            .on_click(cx.listener(move |this, event, _, cx| {
                                if this.is_bot_click(event) {
                                    this.open_bot_chat(&open_bot, cx);
                                }
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &gpui::KeyDownEvent, _, cx| {
                                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                        cx.stop_propagation();
                                        this.open_bot_chat(&key_bot, cx);
                                    }
                                },
                            ))
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_bot_context_menu(
                                menu_bot.clone(),
                                event.position,
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(ball)
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(if status.is_hot() {
                                crate::theme::text()
                            } else {
                                crate::theme::muted()
                            })
                            .when(status.is_hot(), |name| {
                                name.font_weight(gpui::FontWeight::MEDIUM)
                            })
                            .child(label),
                    )
                    .into_any_element()
            })
            .collect();

        // Trailing "+ New" ball
        cells.push(
            div()
                .id("bot-ball/new")
                .w(px(50.))
                .flex_none()
                .focusable()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(7.))
                .when(can_edit, |cell| {
                    cell.when_else(dragging, |c| c.cursor_grabbing(), |c| c.cursor_pointer())
                        .on_click(cx.listener(|this, event, window, cx| {
                            if this.is_bot_click(event) {
                                this.open_bot_form(None, window, cx);
                            }
                        }))
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.open_bot_form(None, window, cx);
                            }
                        }))
                })
                .child(
                    div()
                        .size(px(42.))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(crate::theme::border())
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|ball| ball.border_color(crate::theme::muted()))
                        .child(crate::theme::icon("plus", 18., crate::theme::muted())),
                )
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(crate::theme::muted())
                        .child("New"),
                )
                .into_any_element(),
        );

        let scroll = div()
            .id("bots-row-scroll")
            .overflow_x_scroll()
            .track_scroll(&self.bots_row_scroll)
            .pt(px(8.))
            .pb(px(6.))
            .pl(px(4.))
            .pr(px(2.))
            .flex()
            .items_start()
            .gap(px(10.))
            .children(cells)
            .when(dragging, |row| row.cursor_grabbing())
            .on_scroll(cx.listener(|this, _, _, _| this.bots_page = None))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                this.bots_page = None;
                this.bots_drag = Some(row_scroll::Drag::new(
                    event.position.x.into(), -f32::from(this.bots_row_scroll.offset().x),
                ));
                cx.notify();
            }))
            // Child clicks bubble before this cleanup, so they can still see the drag.
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_bots_drag))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_bots_drag));
        let [left, right] = super::scroll_edges(&self.bots_row_scroll);
        out.push(
            div()
                .relative()
                .group("bots-strip")
                .child(scroll)
                .when(self.bots_drag.is_some(), |row| {
                    let moved = cx.listener(Self::move_bots_drag);
                    row.child(gpui::canvas(|_, _, _| (), move |_, _, window, _| {
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Capture {
                                moved(event, window, cx);
                            }
                        });
                    }).absolute().inset_0())
                })
                .child(super::scroll_fades(&self.bots_row_scroll, theme::sidebar()))
                .when(left && !dragging, |row| row.child(self.bots_chevron(false, cx)))
                .when(right && !dragging, |row| row.child(self.bots_chevron(true, cx)))
                .into_any_element(),
        );
        out
    }

    fn is_bot_click(&self, event: &gpui::ClickEvent) -> bool {
        // Include the release point even if the last mouse move was coalesced.
        let (Some(drag), gpui::ClickEvent::Mouse(click)) = (self.bots_drag, event) else {
            return true;
        };
        !drag.is_drag(click.up.position.x.into())
    }

    fn move_bots_drag(&mut self, event: &gpui::MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.bots_drag else { return };
        let handle = &self.bots_row_scroll;
        if event.pressed_button != Some(MouseButton::Left) {
            self.bots_drag = None;
        } else if let Some(offset) = drag.moved(event.position.x.into(), handle.max_offset().x.into()) {
            handle.set_offset(gpui::point(px(-offset), px(0.)));
        }
        cx.notify();
    }

    fn finish_bots_drag(&mut self, _: &gpui::MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.bots_drag.take().is_some() {
            cx.notify();
        }
    }

    fn open_bot_context_menu(
        &self,
        bot: RosterBot,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_edit = self.can_edit_bots();
        let can_open = self.connected && self.can_switch();
        let view = cx.entity().clone();
        let name = bot.name().to_owned();
        let pinned = bot.is_pinned();
        let hidden = bot.is_hidden();
        let label = bot_display_name(bot.clone(), false);
        let handle = format!("@{}", bot_handle_for_bot(bot.clone()));

        let mut entries = Vec::new();
        if can_open {
            let v = view.clone();
            let b = bot.clone();
            entries.push(crate::theme::entry(
                "message-square",
                "Open Bot Chat",
                move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.close_all_bots(cx);
                        this.open_bot_chat(&b, cx);
                    });
                },
            ));
            let v = view.clone();
            let profile = name.clone();
            entries.push(crate::theme::entry(
                "plus",
                format!("New chat with {label}"),
                move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.close_all_bots(cx);
                        this.open_draft(Some(profile.clone()), None, None, None, cx);
                    });
                },
            ));
        }
        let v = view.clone();
        let id = bot.id();
        entries.push(crate::theme::entry(
            "clock",
            "Recent chats",
            move |_, cx| {
                v.update(cx, |this, cx| {
                    this.bots_sheet_open = true;
                    this.bot_chats = Some((id.clone(), false));
                    cx.notify();
                });
            },
        ));
        if can_edit {
            let v = view.clone();
            let b = bot.clone();
            entries.push(crate::theme::entry(
                "pencil",
                "Edit…",
                move |window, cx| {
                    v.update(cx, |this, cx| this.open_bot_form(Some(&b), window, cx));
                },
            ));
        }
        {
            let v = view.clone();
            let n = name.clone();
            entries.push(crate::theme::entry("clock", "Routines", move |_, cx| {
                v.update(cx, |this, cx| {
                    this.bots_sheet_open = true;
                    this.routines_open = Some(n.clone());
                    this.routines.remove(&n);
                    this.send(Request::Routines(n.clone()), cx);
                    cx.notify();
                });
            }));
        }
        {
            let v = view.clone();
            let h = handle.clone();
            entries.push(crate::theme::entry("copy", "Copy Handle", move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(h.clone()));
                v.update(cx, |this, cx| {
                    this.notice = format!("Copied {h}.");
                    cx.notify();
                });
            }));
        }
        if can_edit {
            let v = view.clone();
            let n = name.clone();
            entries.push(crate::theme::entry(
                "copy-plus",
                "Duplicate",
                move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.run_bot(BotWork::Duplicate { name: n.clone() }, cx);
                    });
                },
            ));
            let v = view.clone();
            let n = name.clone();
            entries.push(crate::theme::entry(
                "pin",
                if pinned { "Unpin" } else { "Pin" },
                move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.run_bot(
                            BotWork::Flag {
                                name: n.clone(),
                                patch: BotMetaPatch {
                                    pinned: Some(!pinned),
                                    ..Default::default()
                                },
                            },
                            cx,
                        );
                    });
                },
            ));
            let v = view.clone();
            let n = name.clone();
            entries.push(crate::theme::entry(
                if hidden { "eye" } else { "eye-off" },
                if hidden { "Show" } else { "Hide" },
                move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.run_bot(
                            BotWork::Flag {
                                name: n.clone(),
                                patch: BotMetaPatch {
                                    hidden: Some(!hidden),
                                    ..Default::default()
                                },
                            },
                            cx,
                        );
                    });
                },
            ));
            if !bot.is_default() {
                let v = view.clone();
                let n = name.clone();
                let l = label.clone();
                entries.push(crate::theme::entry("trash-2", "Delete…", move |_, cx| {
                    v.update(cx, |this, cx| {
                        this.confirm_delete = Some(Confirm::Bot {
                            name: n.clone(),
                            title: l.clone(),
                        });
                        cx.notify();
                    });
                }));
            }
        }
        crate::theme::open_menu(position, entries, window, cx);
    }

    /// The retained "All bots" sheet modal (opened via "See all" or `+ New` or `⌘K`).
    pub(super) fn render_bots_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_edit = self.can_edit_bots();
        let can_refresh = self.connected && self.can_switch();
        if let Some(editor) = self.bot_form_view(cx) {
            return div()
                .id("bot-editor-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(crate::theme::scrim())
                .flex()
                .items_center()
                .justify_center()
                .child(editor)
                .into_any_element();
        }
        if let Some((id, all)) = &self.bot_chats {
            if let Some(bot) = self.roster_rows().into_iter().find(|bot| bot.id() == *id) {
                return self.bot_chats_page(bot, *all, cx);
            }
        }
        let content = self.bots_tab(cx);

        let card = div()
            .id("bots-sheet-card")
            .w(px(500.))
            .max_w(px(540.))
            .max_h(px(620.))
            .rounded(px(16.))
            .border_1()
            .border_color(crate::theme::border())
            .bg(crate::theme::sidebar())
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(crate::theme::border())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("All bots"),
                    )
                    .child(
                        small("sheet-new-bot", "New bot…", can_edit).when(can_edit, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| {
                                this.open_bot_form(None, window, cx);
                            }))
                        }),
                    )
                    .child(
                        crate::theme::icon_button(
                            "sheet-refresh-bots",
                            "refresh-cw",
                            "Refresh bots",
                            false,
                            can_refresh,
                        )
                        .when(can_refresh, |button| {
                            button.on_click(cx.listener(|this, _, _, cx| {
                                this.request_bots(cx);
                                this.request_groups(cx);
                            }))
                        }),
                    )
                    .child(
                        crate::theme::icon_button("close-bots-sheet", "x", "Close", false, true)
                            .on_click(cx.listener(|this, _, _, cx| this.close_all_bots(cx))),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(crate::theme::border())
                    .child(
                        div()
                            .px_2()
                            .rounded_md()
                            .border_1()
                            .border_color(crate::theme::border())
                            .bg(crate::theme::surface())
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(crate::theme::icon("search", 14., crate::theme::muted()))
                            .child(div().flex_1().min_w_0().child(self.bot_search.clone())),
                    ),
            )
            .child(
                div()
                    .id("bots-sheet-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(content),
            );

        div()
            .id("bots-sheet-scrim")
            .absolute()
            .inset_0()
            .bg(crate::theme::scrim())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_all_bots(cx)),
            )
            .child(card)
            .into_any_element()
    }

    pub(super) fn bots_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let query = self.bot_search.read(cx).content.clone();
        match &self.bots {
            None if self.connected => out.push(muted("Loading bots…").into_any_element()),
            None => out.push(muted("Connect a gateway to see its bots.").into_any_element()),
            Some(Err(error)) => out.push(muted(error.clone()).into_any_element()),
            Some(Ok(_)) => {
                let rows: Vec<RosterBot> = self
                    .roster_rows()
                    .into_iter()
                    .filter(|bot| crate::bot_row::bot_matches_search(bot, &query))
                    .collect();
                let (hidden, shown): (Vec<_>, Vec<_>) =
                    rows.into_iter().partition(|bot| bot.is_hidden());
                if shown.is_empty() && hidden.is_empty() {
                    out.push(muted("No bots match your search.").into_any_element());
                }
                for bot in &shown {
                    out.extend(self.bot_row(bot, cx));
                }
                if !hidden.is_empty() {
                    let open = self.bots_hidden_open || !query.trim().is_empty();
                    out.push(
                        small(
                            "hidden-bots",
                            &format!(
                                "{} Hidden bots  {}",
                                if open { "▾" } else { "▸" },
                                hidden.len()
                            ),
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bots_hidden_open = !this.bots_hidden_open;
                            cx.notify();
                        }))
                        .into_any_element(),
                    );
                    if open {
                        for bot in &hidden {
                            out.extend(self.bot_row(bot, cx));
                        }
                    }
                }
            }
        }
        out.extend(self.groups_section(cx));
        out
    }

    fn bot_row(&self, bot: &RosterBot, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let name = bot.name().to_owned();
        let key = bot.id();
        let open_chat = self.showing_bot_chat(bot);
        let can_open = self.connected && self.can_switch();
        let unread = self.bot_unread.contains(&name);
        let label = format!(
            "{}{}",
            if bot.is_pinned() { "📌 " } else { "" },
            bot_display_name(bot.clone(), false)
        );
        let spec = self.bot_mark_spec(bot, None);
        let status = spec.status;
        let avatar =
            crate::bot_mark::bot_ball_with_status(spec, 26., status, crate::theme::sidebar());
        let subtitle = bot_subtitle(bot.clone());
        let row = {
            let bot = bot.clone();
            div()
                .id(SharedString::from(format!("bot/{key}")))
                .flex_1()
                .min_w_0()
                .px_2()
                .py_1()
                .rounded_md()
                .flex()
                .items_center()
                .gap_2()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener({
                        let bot = bot.clone();
                        move |this, event: &gpui::MouseDownEvent, window, cx| {
                            this.open_bot_context_menu(bot.clone(), event.position, window, cx);
                        }
                    }),
                )
                .when(open_chat, |row| row.bg(crate::theme::selected()))
                .when(can_open && !open_chat, |row| {
                    row.cursor_pointer()
                        .hover(|row| row.bg(crate::theme::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_bot_chat(&bot, cx)))
                })
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .when(unread, |label| {
                                    label.font_weight(gpui::FontWeight::SEMIBOLD)
                                })
                                .child(label),
                        )
                        .child(muted(subtitle).truncate()),
                )
        };
        let menu_open = self.bot_menu.as_ref() == Some(&key);
        let menu = {
            let key = key.clone();
            item(
                SharedString::from(format!("bot-menu/{key}")),
                "⋯".into(),
                menu_open,
                true,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bot_menu = if this.bot_menu.as_ref() == Some(&key) {
                    None
                } else {
                    Some(key.clone())
                };
                cx.notify();
            }))
        };
        let mut out = vec![
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(row)
                .child(menu)
                .into_any_element(),
        ];
        if menu_open {
            out.push(self.bot_actions(bot, cx));
        }
        if self.routines_open.as_ref() == Some(&name) {
            out.push(self.routines(&name, cx));
        }
        out
    }

    fn bot_chats_page(&self, bot: RosterBot, all: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = self
            .profiles
            .iter()
            .find(|g| g.profile.name == bot.name())
            .map(|g| g.sessions.clone())
            .unwrap_or_default();
        let rows = hermes_core::design::bot_row::bot_other_chats(bot.clone(), rows);
        let enabled = self.connected && self.can_switch();
        let name = bot.name().to_owned();
        let main = |id, label: &str, cx: &mut Context<Self>| {
            let bot = bot.clone();
            item(id, label.to_owned(), false, enabled).when(enabled, |button| {
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.close_all_bots(cx);
                    this.open_bot_chat(&bot, cx);
                }))
            })
        };
        let mut card = div()
            .id("bot-chats")
            .w(px(560.))
            .max_h(px(620.))
            .overflow_y_scroll()
            .bg(crate::theme::sidebar())
            .rounded(px(16.))
            .shadow_lg()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::bot_mark::bot_mark(
                        self.bot_mark_spec(&bot, None),
                        52.,
                    ))
                    .child(div().flex_1().child(bot_display_name(bot.clone(), false)))
                    .child(
                        small("bot-chats-close", "Close", true)
                            .on_click(cx.listener(|this, _, _, cx| this.close_all_bots(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(main("bot-main", "Open Bot Chat", cx))
                    .child(
                        small("bot-new-chat", "New chat", enabled).when(enabled, |button| {
                            let profile = name.clone();
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.close_all_bots(cx);
                                this.open_draft(Some(profile.clone()), None, None, None, cx);
                            }))
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child("Chats")
                    .when(!all, |header| {
                        header.child(
                            small(
                                "all-bot-chats",
                                &format!("Show all ({})", rows.len() + 1),
                                true,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some((_, all)) = &mut this.bot_chats {
                                    *all = true;
                                }
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(main("bot-main-row", "Bot Chat · Main", cx));
        for row in rows.iter().take(if all { rows.len() } else { 3 }) {
            let (id, profile) = (row.session_id.clone(), row.profile.clone());
            let icon = if hermes_core::cron_jobs::is_cron_session(row.clone()) {
                "clock"
            } else {
                "message-square"
            };
            card = card.child(
                div()
                    .id(SharedString::from(format!("bot-session/{id}")))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .child(crate::theme::icon(icon, 16., crate::theme::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .child(super::sidebar::row_title(row).to_owned()),
                            )
                            .children(row.preview.clone().map(|text| muted(text).truncate())),
                    )
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(crate::theme::hover()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_all_bots(cx);
                                this.open_chat(id.clone(), profile.clone(), cx);
                            }))
                    }),
            );
        }
        card = card
            .child(muted(
                "Each chat has its own context. Memory, skills and routines are shared.",
            ))
            .child(self.bot_actions(&bot, cx));
        if self.routines_open.as_ref() == Some(&name) {
            card = card.child(self.routines(&name, cx));
        }
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(crate::theme::scrim())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.close_all_bots(cx)),
            )
            .child(card)
            .into_any_element()
    }

    fn bot_actions(&self, bot: &RosterBot, cx: &mut Context<Self>) -> AnyElement {
        let can_edit = self.can_edit_bots();
        let key = bot.id();
        let name = bot.name().to_owned();
        let flag = |label: &str, patch: BotMetaPatch, cx: &mut Context<Self>| {
            let name = name.clone();
            small(
                SharedString::from(format!("bot-{label}/{key}")),
                label,
                can_edit,
            )
            .when(can_edit, |button| {
                button.on_click(cx.listener(move |this, _, _, cx| {
                    this.run_bot(
                        BotWork::Flag {
                            name: name.clone(),
                            patch: patch.clone(),
                        },
                        cx,
                    );
                }))
            })
            .into_any_element()
        };
        let mut buttons = Vec::new();
        if self.bot_chats.is_none() {
            let bot = bot.clone();
            let id = bot.id();
            let profile = name.clone();
            let can_open = self.connected && self.can_switch();
            let label = format!("New chat with {}", bot_display_name(bot.clone(), false));
            buttons.push(
                small("bot-open-main", "Open Bot Chat", can_open)
                    .when(can_open, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.close_all_bots(cx);
                            this.open_bot_chat(&bot, cx);
                        }))
                    })
                    .into_any_element(),
            );
            buttons.push(
                small("bot-fresh", &label, can_open)
                    .when(can_open, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.close_all_bots(cx);
                            this.open_draft(Some(profile.clone()), None, None, None, cx);
                        }))
                    })
                    .into_any_element(),
            );
            buttons.push(
                small("bot-recent", "Recent chats", true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bot_chats = Some((id.clone(), false));
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        {
            let bot = bot.clone();
            buttons.push(
                small(
                    SharedString::from(format!("bot-edit/{key}")),
                    "Edit…",
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(move |this, _, window, cx| {
                        this.open_bot_form(Some(&bot), window, cx)
                    }))
                })
                .into_any_element(),
            );
        }
        {
            let name = name.clone();
            let open = self.routines_open.as_ref() == Some(&name);
            buttons.push(
                item(
                    SharedString::from(format!("bot-routines/{key}")),
                    "Routines".into(),
                    open,
                    true,
                )
                .text_xs()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.routines_open.as_ref() == Some(&name) {
                        this.routines_open = None;
                    } else {
                        this.routines_open = Some(name.clone());
                        this.routines.remove(&name);
                        this.send(Request::Routines(name.clone()), cx);
                    }
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        {
            let handle = format!("@{}", bot_handle_for_bot(bot.clone()));
            buttons.push(
                small(
                    SharedString::from(format!("bot-handle/{key}")),
                    "Copy Handle",
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(handle.clone()));
                    this.notice = format!("Copied {handle}.");
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        {
            let name = name.clone();
            buttons.push(
                small(
                    SharedString::from(format!("bot-duplicate/{key}")),
                    "Duplicate",
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.run_bot(BotWork::Duplicate { name: name.clone() }, cx)
                    }))
                })
                .into_any_element(),
            );
        }
        let pinned = bot.is_pinned();
        buttons.push(flag(
            if pinned { "Unpin" } else { "Pin" },
            BotMetaPatch {
                pinned: Some(!pinned),
                ..Default::default()
            },
            cx,
        ));
        let hidden = bot.is_hidden();
        buttons.push(flag(
            if hidden { "Show" } else { "Hide" },
            BotMetaPatch {
                hidden: Some(!hidden),
                ..Default::default()
            },
            cx,
        ));
        if !bot.is_default() {
            let title = bot_display_name(bot.clone(), false);
            buttons.push(
                small(
                    SharedString::from(format!("bot-delete/{key}")),
                    "Delete…",
                    can_edit,
                )
                .text_color(crate::theme::danger())
                .when(can_edit, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.confirm_delete = Some(Confirm::Bot {
                            name: name.clone(),
                            title: title.clone(),
                        });
                        cx.notify();
                    }))
                })
                .into_any_element(),
            );
        }
        div()
            .pl_3()
            .pb_1()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(buttons)
            .into_any_element()
    }

    /// A bot's routines (its cron jobs): pause, resume or remove each one.
    fn routines(&self, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let jobs: Vec<RoutineJob> = match self.routines.get(name) {
            None => return muted("Loading routines…").pl_3().into_any_element(),
            Some(Err(error)) => return muted(error.clone()).pl_3().into_any_element(),
            Some(Ok(list)) => routine_jobs_for_bot(list.clone(), name.to_owned()),
        };
        let can_edit = self.can_edit_bots();
        let mut rows = vec![muted("Routines").into_any_element()];
        if jobs.is_empty() {
            rows.push(
                muted("No routines yet. Ask the bot in its chat to set one up.").into_any_element(),
            );
        }
        for (index, job) in jobs.into_iter().enumerate() {
            let active = bot_routine_active(job.clone());
            let issue = bot_routine_issue(job.clone());
            let title = routine_title(job.clone());
            let toggle = {
                let (name, id) = (name.to_owned(), job.job_id.clone());
                small(
                    ("routine-toggle", index),
                    if active { "Pause" } else { "Resume" },
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        let action = if active {
                            RoutineAction::Pause
                        } else {
                            RoutineAction::Resume
                        };
                        this.routine_action(name.clone(), id.clone(), action, cx);
                    }))
                })
            };
            let remove = {
                let (name, id, title) = (name.to_owned(), job.job_id.clone(), title.clone());
                small(("routine-remove", index), "Remove…", can_edit)
                    .text_color(crate::theme::danger())
                    .when(can_edit, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_delete = Some(Confirm::Routine {
                                name: name.clone(),
                                job: id.clone(),
                                title: title.clone(),
                            });
                            cx.notify();
                        }))
                    })
            };
            let mut detail = vec![job.schedule.clone()];
            detail.push(if active { "on".into() } else { "paused".into() });
            if let Some(next) = job.next_run_at.clone().filter(|_| active) {
                detail.push(format!("next {next}"));
            }
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .pb_1()
                    .child(div().text_xs().truncate().child(title))
                    .child(muted(detail.join(" · ")).truncate())
                    .children(issue.map(|issue| muted(issue).text_color(crate::theme::danger())))
                    .child(div().flex().gap_1().child(toggle).child(remove))
                    .into_any_element(),
            );
        }
        div()
            .pl_3()
            .pb_1()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows)
            .into_any_element()
    }

    /// The `@` completions for the word being typed, from the roster.
    pub(super) fn mention_suggestions(&self, input: &str) -> Vec<(String, String)> {
        let Some(word) = input.rsplit(char::is_whitespace).next() else {
            return Vec::new();
        };
        let Some(query) = word.strip_prefix('@') else {
            return Vec::new();
        };
        let rows = self.roster_rows();
        if rows.is_empty() {
            return Vec::new();
        }
        let profile = self.session.as_ref().map(|(_, profile)| profile.clone());
        bot_mention_completions(query.to_owned(), rows, self.gateway.clone(), profile)
            .into_iter()
            .take(6)
            .map(|item| (item.insert, item.meta))
            .collect()
    }

    /// The text to send after the bot rules: a note naming mentioned bots, and `/new` or `/reset`
    /// in a bot's own chat becoming `/compact` (a bot's chat is never reset).
    pub(super) fn apply_bot_middleware(&self, text: String) -> String {
        let rows = self.roster_rows();
        if rows.is_empty() {
            return text;
        }
        let profile = self.session.as_ref().map(|(_, profile)| profile.clone());
        bot_middleware(
            text.clone(),
            rows,
            self.gateway.clone(),
            profile,
            self.on_bot_chat(),
        )
        .map(|output| output.text)
        .unwrap_or(text)
    }
}

#[test]
fn editor_auto_and_explicit_picks_are_independent() {
    let mut form = BotForm::default();
    assert_eq!(form.look, Look::default());
    form.look.shape = hermes_core::bot_shape_pick("drop".into());
    form.look.color = hermes_core::bot_preset_color("#9B7BFF".into());
    assert_eq!(form.look.shape.as_deref(), Some("droplet"));
    form.look.shape = None;
    assert_eq!(form.look.color.as_deref(), Some("#9b7bff"));
    assert_ne!(form.original_look, form.look);
    form.look.color = None;
    assert_eq!(form.original_look, form.look);
}
