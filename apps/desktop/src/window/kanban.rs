//! Thin GPUI view and window lifecycle glue for Kanban K1–K3 (read, act, and needs-you alerts).
//! State transitions, actions, lanes, timers, docking threshold, and poll gates live in `crate::kanban_model`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AnyElement, Context, Entity, Focusable, FontWeight, MouseButton, SharedString, Subscription, Window, div, prelude::*, px};
use hermes_core::kanban::{
    KANBAN_COLUMNS, KanbanBoard, KanbanBoardInfo, KanbanCard, KanbanColumn, KanbanLinkedTask,
    KanbanNeed, KanbanNeedsScan, KanbanRun, KanbanTaskDetail,
};
use hermes_core::models::ConnectionStatus;
use hermes_core::notifications::kanban_notification_text;

use super::{Desktop, drag_area, item, sidebar::{heading, muted}, since};
use crate::{
    composer::{Composer, ComposerEvent},
    gateway::Request,
    kanban_model::{
        DETAIL_PANE_WIDTH, KANBAN_CHATS_PREVIEW_LIMIT, KANBAN_IN_PROGRESS, KANBAN_POLL_SECS,
        KANBAN_TAP_WAIT_SECS, KANBAN_TASK_UNAVAILABLE, KanbanAvailability, KanbanBoardNotice,
        KanbanEffect, KanbanError, KanbanGatewayState, KanbanMenu, KanbanModal, KanbanModalKind,
        KanbanNewTaskForm, KanbanState, KanbanTapStep, KanbanTaskAction, KanbanTaskDrawer,
        KanbanTaskNotice, KanbanTaskTarget, KanbanWriteOutcome, KanbanWriteRequest,
        PendingKanbanTap, TaskLoadState, active_board_name, board_slug_for_selection,
        evaluate_pending_tap, format_attachment_size, format_board_notice, format_kanban_duration,
        format_task_error, format_task_notice, kanban_detail_docked, kanban_lanes,
        kanban_needs_interval_secs, kanban_open_run_seconds, kanban_run_seconds,
        kanban_status_label, kanban_task_actions,
    },
    markdown, select::At, theme,
};

/// Text inputs owned by `Desktop` for the Kanban comment composer and New-task modal.
pub(super) struct KanbanInputs {
    pub comment: Entity<Composer>, pub new_title: Entity<Composer>,
    pub new_body: Entity<Composer>, pub new_tenant: Entity<Composer>,
}

impl KanbanInputs {
    pub(super) fn new(cx: &mut Context<Desktop>) -> (Self, Vec<Subscription>) {
        let make = |placeholder: &'static str, submit_enabled: bool, cx: &mut Context<Desktop>| cx.new(|cx| {
            let mut i = Composer::new(cx);
            i.set_placeholder(placeholder);
            i.submit_enabled = submit_enabled;
            i
        });
        let inputs = Self {
            comment: make("Add a comment… (Enter sends, Shift-Enter adds a line)", true, cx),
            new_title: make("Task title", true, cx),
            new_body: make("Description (optional; Shift-Return for a new line)", false, cx),
            new_tenant: make("Tenant (optional)", true, cx),
        };
        let obs_form = |entity: &Entity<Composer>, set: fn(&mut KanbanNewTaskForm) -> &mut String, cx: &mut Context<Desktop>| {
            cx.observe(entity, move |this, input, cx| {
                if let Some(f) = &mut this.kanban.new_task && !f.submitting {
                    let next = input.read(cx).content.clone();
                    let slot = set(f);
                    if *slot != next { *slot = next; f.error = None; cx.notify(); }
                }
            })
        };
        let sub_form = |entity: &Entity<Composer>, set: fn(&mut KanbanNewTaskForm) -> &mut String, cx: &mut Context<Desktop>| {
            cx.subscribe(entity, move |this, input, ComposerEvent::Submit(text), cx| {
                // Return clears an input before its Submit arrives: put the text back.
                input.update(cx, |i, cx| i.restore_draft(text.clone(), cx));
                if let Some(f) = &mut this.kanban.new_task && !f.submitting { *set(f) = text.clone(); }
                this.submit_kanban_new_task(cx);
            })
        };
        let subs = vec![
            cx.observe(&inputs.comment, |this, input, cx| {
                if this.kanban.set_comment_draft(input.read(cx).content.clone()) { cx.notify(); }
            }),
            cx.subscribe(&inputs.comment, |this, input, ComposerEvent::Submit(text), cx| {
                input.update(cx, |i, cx| i.restore_draft(text.clone(), cx));
                this.kanban.set_comment_draft(text.clone());
                this.submit_kanban_comment(cx);
            }),
            obs_form(&inputs.new_title, |f| &mut f.title, cx),
            obs_form(&inputs.new_body, |f| &mut f.body, cx),
            obs_form(&inputs.new_tenant, |f| &mut f.tenant, cx),
            sub_form(&inputs.new_title, |f| &mut f.title, cx),
            sub_form(&inputs.new_tenant, |f| &mut f.tenant, cx),
        ];
        (inputs, subs)
    }
}

#[derive(Clone, Copy)]
enum BtnTone { Primary, Secondary, Danger }

fn action_btn(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, icon: Option<&'static str>, tone: BtnTone, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    let (bg, fg, border) = match tone {
        BtnTone::Primary => (theme::accent(), theme::on_accent(), None),
        BtnTone::Secondary => (theme::surface_alt(), theme::text(), Some(theme::border())),
        BtnTone::Danger => (theme::danger_soft(), theme::danger(), Some(theme::danger())),
    };
    div().id(id).role(gpui::Role::Button).aria_label(label.clone())
        .px(px(10.)).py(px(5.)).rounded(px(7.)).flex().items_center().gap(px(5.))
        .text_xs().font_weight(FontWeight::MEDIUM).bg(bg).text_color(fg)
        .when_some(border, |b, c| b.border_1().border_color(c)).on_mouse_down(MouseButton::Left, theme::keep_press)
        .when(enabled, |b| b.focusable().tab_stop(true).cursor_pointer().focus_visible(|s| s.border_2().border_color(theme::accent()))
            .hover(|s| match tone { BtnTone::Secondary => s.bg(theme::hover()), _ => s.opacity(0.9) }))
        .when(!enabled, |b| b.opacity(0.45).aria_description("Disabled"))
        .when_some(icon, |b, name| b.child(theme::icon(name, 13., fg))).child(label)
}
fn modal_backdrop(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).occlude().absolute().inset_0().bg(theme::scrim()).flex().items_center().justify_center().p_6()
}
fn modal_card(id: &'static str, width: f32) -> gpui::Stateful<gpui::Div> {
    div().id(id).role(gpui::Role::Dialog).occlude().on_mouse_down(MouseButton::Left, theme::keep_press)
        .w(px(width)).max_w_full().rounded(px(12.)).border_1().border_color(theme::border())
        .bg(theme::surface()).shadow_lg().text_color(theme::text()).flex().flex_col()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
fn card_box() -> gpui::Div {
    div().p_2().rounded(px(6.)).bg(theme::surface()).border_1().border_color(theme::border())
}
fn header_bar() -> gpui::Div {
    drag_area(div()).h(px(52.)).flex_none().border_b_1().border_color(theme::border()).flex().items_center().gap_2()
}
fn centered_box() -> gpui::Div {
    div().flex_1().min_h_0().p_6().flex().flex_col().items_center().justify_center().gap_3()
}
fn icon_meta(icon: &'static str, text: String, color: gpui::Rgba) -> AnyElement {
    div().flex().items_center().gap(px(3.)).text_color(color).child(theme::icon(icon, 11., color)).child(text).into_any_element()
}
fn section_divider(title: &'static str) -> gpui::Div {
    div().pt_2().border_t_1().border_color(theme::border()).child(heading(title))
}

fn kanban_run_row(run: &KanbanRun, now_ms: i64) -> gpui::Div {
    let outcome = run.outcome.as_deref().or_else(|| run.ended_at.map(|_| run.status.as_str())).unwrap_or("Running");
    let header = run.profile.as_deref().map_or_else(|| outcome.to_owned(), |p| format!("{p} · {outcome}"));
    let mut sub = Vec::new();
    if run.started_at > 0 { sub.push(format!("Started {}", since(run.started_at as u64))); }
    if let Some(s) = run.elapsed_seconds {
        sub.push(format!("Took {}", format_kanban_duration(s)));
    } else if run.ended_at.is_none() && let Some(s) = kanban_open_run_seconds(run.started_at, now_ms) {
        sub.push(format!("Running for {}", format_kanban_duration(s)));
    }
    card_box().flex().flex_col().gap_1()
        .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(header))
        .when(!sub.is_empty(), |c| c.child(div().text_xs().text_color(theme::muted()).child(sub.join(" · "))))
        .when_some(run.summary.as_ref(), |c, s| c.child(div().text_sm().child(s.clone())))
        .when_some(run.error.as_ref(), |c, e| c.child(div().text_xs().text_color(theme::danger()).child(e.clone())))
}

impl Desktop {
    pub(super) fn is_gateway_connected(&self, id: &str) -> bool {
        matches!(self.statuses.get(id), Some(ConnectionStatus::Connected))
            || (self.connected && self.gateway.as_deref() == Some(id))
    }
    fn active_kanban_live(&self) -> (bool, bool) {
        (self.connected, self.gateway.as_deref().is_some_and(|id| self.is_gateway_paused(id)))
    }
    fn kanban_should_poll_at(&self, viewport_w: f32) -> bool {
        let (connected, paused) = self.active_kanban_live();
        self.kanban.should_poll(
            self.gateway.as_deref(), self.window_active, self.settings_open, connected, paused, viewport_w,
        )
    }
    fn kanban_should_poll(&self) -> bool { self.kanban_should_poll_at(f32::from(self.viewport.width)) }
    pub(super) fn kanban_shown(&self) -> bool {
        let (connected, paused) = self.active_kanban_live();
        self.kanban.is_shown(self.gateway.as_deref(), connected, paused)
    }
    fn dispatch_kanban(&mut self, effect: Option<KanbanEffect>, cx: &mut Context<Self>) {
        let Some(effect) = effect else { return };
        let req = match effect {
            KanbanEffect::Probe { gateway, generation } => Request::KanbanProbe { gateway, generation },
            KanbanEffect::FetchBoard { gateway, board, generation } => Request::KanbanBoard { gateway, board, generation },
            KanbanEffect::FetchTask { gateway, task_id, board, generation } => Request::KanbanTask { gateway, task_id, board, generation },
            KanbanEffect::ScanNeeds { gateway, prior_boards, generation } => Request::KanbanNeedsYou { gateway, prior_boards, generation },
            KanbanEffect::Write(request) => Request::KanbanWrite(request),
        };
        let _ = self.send(req, cx);
    }
    fn refocus_kanban(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kanban.open { window.focus(&self.kanban_focus, cx); }
    }
    fn sync_kanban_comment_input(&self, cx: &mut Context<Self>) {
        let desired = self.kanban.task.as_ref().map(|d| d.comment_draft.as_str()).unwrap_or("");
        let busy = self.kanban.task.as_ref().is_some_and(|d| d.pending_action.is_some());
        self.kanban_inputs.comment.update(cx, |i, cx| {
            i.submit_enabled = !busy;
            i.set_read_only(busy, cx);
            if i.content != desired { i.restore_draft(desired.to_owned(), cx); }
        });
    }
    fn sync_kanban_new_task_inputs(&self, cx: &mut Context<Self>) {
        let (title, body, tenant, sub) = self.kanban.new_task.as_ref().map_or_else(
            || (String::new(), String::new(), String::new(), false),
            |f| (f.title.clone(), f.body.clone(), f.tenant.clone(), f.submitting),
        );
        for (entity, val, allow_submit) in [
            (&self.kanban_inputs.new_title, title, Some(!sub)),
            (&self.kanban_inputs.new_body, body, None),
            (&self.kanban_inputs.new_tenant, tenant, Some(!sub)),
        ] {
            entity.update(cx, |i, cx| {
                if let Some(en) = allow_submit { i.submit_enabled = en; }
                i.set_read_only(sub, cx);
                if i.content != val { i.restore_draft(val, cx); }
            });
        }
    }
    pub(super) fn probe_kanban(&mut self, gateway: &str, cx: &mut Context<Self>) {
        if self.gateway.as_deref() != Some(gateway) { return; }
        let effect = self.kanban.begin_probe(gateway, self.connected, self.is_gateway_paused(gateway));
        self.dispatch_kanban(effect, cx);
    }
    pub(super) fn on_kanban_gateway_connected(&mut self, gateway: &str, cx: &mut Context<Self>) {
        self.kanban.on_gateway_connected(gateway);
        if self.gateway.as_deref() == Some(gateway) { self.probe_kanban(gateway, cx); }
        self.scan_kanban_needs_for(gateway, cx);
        self.schedule_kanban_needs_timer(cx);
    }
    pub(super) fn on_kanban_activation_changed(&mut self, was_active: bool, cx: &mut Context<Self>) {
        if self.window_active { self.on_kanban_became_active(cx); } else { self.cancel_kanban_poll(); }
        if self.window_active != was_active {
            if self.window_active { self.scan_all_kanban_needs(cx); }
            self.schedule_kanban_needs_timer(cx);
        }
    }
    pub(super) fn scan_kanban_needs_for(&mut self, gateway: &str, cx: &mut Context<Self>) {
        let (connected, paused) = (self.is_gateway_connected(gateway), self.is_gateway_paused(gateway));
        if !self.kanban.can_scan_needs(gateway, connected, paused) { return; }
        let gw_state = self.kanban.gateway_state(gateway);
        if self.gateway.as_deref() == Some(gateway) && gw_state.is_none_or(|s| s.availability == KanbanAvailability::Unknown) {
            if !gw_state.is_some_and(|s| s.probe_in_flight) { self.probe_kanban(gateway, cx); }
            return;
        }
        let eff = self.kanban.begin_needs_scan(gateway, connected, paused);
        self.dispatch_kanban(eff, cx);
    }
    pub(super) fn scan_all_kanban_needs(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.gateways.iter().map(|g| g.id.clone()).collect();
        for id in ids { self.scan_kanban_needs_for(&id, cx); }
    }
    pub(super) fn schedule_kanban_needs_timer(&mut self, cx: &mut Context<Self>) {
        if !self.gateways.iter().any(|g| self.kanban.can_scan_needs(&g.id, self.is_gateway_connected(&g.id), g.paused)) {
            self.kanban_needs_timer = None;
            return;
        }
        let secs = kanban_needs_interval_secs(self.window_active);
        if self.kanban_needs_timer.as_ref().is_some_and(|(cur, _)| *cur == secs) { return; }
        self.kanban_needs_timer = Some((secs, cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(secs)).await;
            let _ = this.update(cx, |this, cx| {
                this.kanban_needs_timer = None;
                this.scan_all_kanban_needs(cx);
                this.schedule_kanban_needs_timer(cx);
            });
        })));
    }
    pub(super) fn request_open_kanban_task(&mut self, target: KanbanTaskTarget, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.pending_show = None;
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(KANBAN_TAP_WAIT_SECS)).await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_kanban_tap.take().is_some() { this.notice = KANBAN_TASK_UNAVAILABLE.into(); cx.notify(); }
            });
        });
        self.pending_kanban_tap = Some((PendingKanbanTap::new(target), timeout));
        self.advance_pending_kanban_tap(window, cx);
    }
    fn finish_open_kanban(&mut self, effects: Vec<KanbanEffect>, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.close_group(cx);
        (self.inspector.open, self.kanban_poll) = (false, None);
        self.sync_workspace(cx);
        self.sync_kanban_comment_input(cx);
        self.sync_kanban_new_task_inputs(cx);
        for eff in effects { self.dispatch_kanban(Some(eff), cx); }
        if self.kanban_should_poll() { self.schedule_kanban_poll(cx); }
        if let Some(w) = window { w.focus(&self.kanban_focus, cx); }
        cx.notify();
    }
    pub(super) fn advance_pending_kanban_tap(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        loop {
            let Some((mut pending, timeout)) = self.pending_kanban_tap.take() else { return };
            let gw = pending.target.gateway.clone();
            let (exists, paused) = self.gateways.iter().find(|g| g.id == gw).map_or((false, false), |g| (true, g.paused));
            let step = evaluate_pending_tap(
                &mut pending, self.gateways_loaded, self.can_switch(), self.gateway.as_deref(),
                exists, paused, self.is_gateway_connected(&gw), self.statuses.get(&gw), self.kanban.gateway_state(&gw),
            );
            match step {
                KanbanTapStep::Unavailable => { self.notice = KANBAN_TASK_UNAVAILABLE.into(); cx.notify(); return; }
                KanbanTapStep::Open => {
                    self.hide_settings(cx);
                    let (c, p) = self.active_kanban_live();
                    let effects = self.kanban.open_pinned_task(&pending.target, c, p);
                    if effects.is_empty() { self.notice = KANBAN_TASK_UNAVAILABLE.into(); cx.notify(); }
                    else { self.withdraw_open_kanban_task_notification(); self.finish_open_kanban(effects, window.as_deref_mut(), cx); }
                    return;
                }
                step => {
                    self.pending_kanban_tap = Some((pending, timeout));
                    match step {
                        KanbanTapStep::ConnectGateway => self.connect_gateway(gw, false, cx),
                        KanbanTapStep::SwitchGateway => { self.show_gateway(gw, cx); continue; }
                        KanbanTapStep::ProbeGateway => self.probe_kanban(&gw, cx),
                        _ => {}
                    }
                    return;
                }
            }
        }
    }
    pub(super) fn open_kanban(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (connected, paused) = self.active_kanban_live();
        if !self.kanban.button_shown(self.gateway.as_deref(), connected, paused) { return; }
        let gw = self.gateway.clone().unwrap_or_default();
        let eff = self.kanban.open_view(&gw, connected, paused);
        self.finish_open_kanban(eff.into_iter().collect(), Some(window), cx);
    }
    pub(super) fn close_kanban(&mut self, cx: &mut Context<Self>) {
        self.kanban_poll = None;
        if self.kanban.close_view() {
            self.sync_kanban_comment_input(cx);
            self.sync_workspace(cx);
            cx.notify();
        }
    }
    pub(super) fn refresh_kanban(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        self.kanban_poll = None;
        let effect = self.kanban.begin_refresh(&gateway, manual, self.connected, self.is_gateway_paused(&gateway));
        self.dispatch_kanban(effect, cx);
        cx.notify();
    }
    pub(super) fn on_kanban_gateway_inactive(&mut self, gateway: &str, cx: &mut Context<Self>) {
        let was_open = self.kanban.open;
        if self.gateway.as_deref() == Some(gateway) { self.kanban_poll = None; }
        let changed = self.kanban.on_gateway_inactive(gateway, self.gateway.as_deref());
        self.finish_kanban_needs(was_open, cx);
        if changed {
            self.sync_kanban_comment_input(cx);
            self.sync_workspace(cx);
        }
    }
    pub(super) fn finish_kanban_needs(&mut self, was_open: bool, cx: &mut Context<Self>) {
        self.apply_kanban_needs_diff();
        if self.kanban.open && !self.kanban_shown() && self.kanban.needs.total_count() == 0 {
            self.close_kanban(cx);
        } else if was_open && !self.kanban.open {
            self.kanban_poll = None;
            self.sync_workspace(cx);
        }
        self.schedule_kanban_needs_timer(cx);
        cx.notify();
    }
    pub(super) fn handle_kanban_needs(
        &mut self, gateway: String, generation: u64,
        result: Result<Option<KanbanNeedsScan>, KanbanError>, cx: &mut Context<Self>,
    ) {
        let (was_open, active) = (self.kanban.open, self.gateway.clone());
        let (connected, paused) = (self.is_gateway_connected(&gateway), self.is_gateway_paused(&gateway));
        let follow = self.kanban.apply_needs_scan(&gateway, active.as_deref(), generation, connected, paused, result);
        self.finish_kanban_needs(was_open, cx);
        self.dispatch_kanban(follow, cx);
    }
    pub(super) fn on_kanban_became_active(&mut self, cx: &mut Context<Self>) {
        if self.window_active && !self.settings_open { self.withdraw_open_kanban_task_notification(); }
        if self.kanban_should_poll() { self.refresh_kanban(false, cx); } else { self.kanban_poll = None; }
    }
    pub(super) fn cancel_kanban_poll(&mut self) { self.kanban_poll = None; }
    pub(super) fn sync_kanban_poll_for_viewport(&mut self, viewport_w: f32, cx: &mut Context<Self>) {
        if !self.kanban.open { return; }
        if !self.kanban_should_poll_at(viewport_w) { self.kanban_poll = None; }
        else if self.kanban_poll.is_none() { self.schedule_kanban_poll(cx); }
    }
    fn schedule_kanban_poll(&mut self, cx: &mut Context<Self>) {
        self.kanban_poll = None;
        if !self.kanban_should_poll() { return; }
        self.kanban_poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(KANBAN_POLL_SECS)).await;
            let _ = this.update(cx, |this, cx| {
                this.kanban_poll = None;
                if this.kanban_should_poll() { this.refresh_kanban(false, cx); }
            });
        }));
    }
    fn finish_kanban_read(&mut self, was_open: bool, follow_up: Option<KanbanEffect>, reschedule: bool, cx: &mut Context<Self>) {
        self.apply_kanban_needs_diff();
        if was_open && !self.kanban.open { self.kanban_poll = None; self.sync_workspace(cx); }
        if let Some(effect) = follow_up {
            self.kanban_poll = None;
            self.dispatch_kanban(Some(effect), cx);
        } else if self.kanban_should_poll() && (reschedule || self.kanban_poll.is_none()) {
            self.schedule_kanban_poll(cx);
        }
        cx.notify();
    }
    pub(super) fn handle_kanban_probed(
        &mut self, gateway: String, generation: u64,
        result: Result<Option<Vec<KanbanBoardInfo>>, KanbanError>, cx: &mut Context<Self>,
    ) {
        let (was_open, active) = (self.kanban.open, self.gateway.clone());
        let was_unknown = self.kanban.gateway_state(&gateway).is_none_or(|s| s.availability == KanbanAvailability::Unknown);
        let follow = self.kanban.apply_probe(&gateway, active.as_deref(), generation, result);
        if was_unknown && self.kanban.gateway_state(&gateway).is_some_and(|s| s.availability == KanbanAvailability::Available) {
            self.scan_kanban_needs_for(&gateway, cx);
        }
        self.schedule_kanban_needs_timer(cx);
        self.finish_kanban_read(was_open, follow, false, cx);
    }
    pub(super) fn handle_kanban_board(
        &mut self, gateway: String, board: Option<String>, generation: u64,
        result: Result<Option<KanbanBoard>, KanbanError>, cx: &mut Context<Self>,
    ) {
        let (was_open, active) = (self.kanban.open, self.gateway.clone());
        let follow = self.kanban.apply_board(&gateway, active.as_deref(), board.as_deref(), generation, now_ms(), result);
        self.finish_kanban_read(was_open, follow, true, cx);
    }
    pub(super) fn handle_kanban_task(
        &mut self, gateway: String, task_id: String, generation: u64,
        result: Result<Box<KanbanTaskDetail>, KanbanError>, cx: &mut Context<Self>,
    ) {
        let unavailable_tap = self.kanban.task.as_ref().is_some_and(|d| d.pinned_tap)
            && matches!(&result, Err(KanbanError::NotFound(_)));
        if self.kanban.apply_task(&gateway, &task_id, generation, result.map(|d| *d)) {
            if unavailable_tap { self.scan_kanban_needs_for(&gateway, cx); }
            self.sync_kanban_comment_input(cx);
            cx.notify();
        }
    }
    pub(super) fn handle_kanban_written(
        &mut self, request: KanbanWriteRequest, result: Result<KanbanWriteOutcome, KanbanError>,
        window: Option<&mut Window>, cx: &mut Context<Self>,
    ) {
        let (was_open, active) = (self.kanban.open, self.gateway.clone());
        let had_form = self.kanban.new_task.as_ref().is_some_and(|f| active.as_deref() == Some(f.gateway_id.as_str()));
        let had_task = self.kanban.task.is_some();
        let (connected, paused) = self.active_kanban_live();
        let gw = request.gateway.clone();
        let rescan = match &result {
            Ok(KanbanWriteOutcome::ApproveChecked(d)) => d.task.status != "review",
            Ok(_) | Err(KanbanError::Conflict(_)) => true,
            Err(_) => false,
        };
        let gw_live = active.as_deref() == Some(gw.as_str()) && connected && !paused;
        let gw_paused = self.is_gateway_paused(&gw);
        let effects = self.kanban.apply_write(request, active.as_deref(), gw_live, gw_paused, result);
        self.apply_kanban_needs_diff();
        if was_open && !self.kanban.open { self.kanban_poll = None; self.sync_workspace(cx); }
        self.sync_kanban_comment_input(cx);
        self.sync_kanban_new_task_inputs(cx);
        if let Some(w) = window && ((had_form && self.kanban.new_task.is_none()) || (had_task && self.kanban.task.is_none())) {
            self.refocus_kanban(w, cx);
        }
        if !effects.is_empty() {
            self.kanban_poll = None;
            for eff in effects { self.dispatch_kanban(Some(eff), cx); }
        } else if self.kanban_should_poll() && self.kanban_poll.is_none() {
            self.schedule_kanban_poll(cx);
        }
        if rescan { self.scan_kanban_needs_for(&gw, cx); }
        cx.notify();
    }
    pub(super) fn dismiss_kanban_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.kanban.open_menu.is_none() && self.kanban.modal.is_none()
            && self.kanban.new_task.as_ref().is_some_and(|f| self.gateway.as_deref() != Some(f.gateway_id.as_str()))
        {
            return false;
        }
        if !self.kanban.dismiss_overlay() { return false; }
        self.refocus_kanban(window, cx);
        cx.notify();
        true
    }
    fn close_kanban_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.kanban.modal = None;
        window.focus(&self.kanban_focus, cx);
        cx.notify();
    }
    fn close_kanban_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.kanban.dismiss_new_task() { window.focus(&self.kanban_focus, cx); cx.notify(); }
    }
    pub(super) fn close_kanban_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (connected, paused) = self.active_kanban_live();
        let effect = self.kanban.close_task(connected, paused);
        self.sync_kanban_comment_input(cx);
        self.dispatch_kanban(effect, cx);
        if self.kanban.task.is_none() && self.kanban_should_poll() && self.kanban_poll.is_none() {
            self.refresh_kanban(false, cx);
        }
        window.focus(&self.kanban_focus, cx);
        cx.notify();
    }
    fn reload_kanban_task(&mut self, cx: &mut Context<Self>) {
        let (connected, paused) = self.active_kanban_live();
        let effect = self.kanban.reload_task(connected, paused);
        self.dispatch_kanban(effect, cx);
        cx.notify();
    }
    fn open_kanban_new_task(&mut self, parent: Option<KanbanLinkedTask>, from_triage: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(gateway) = self.gateway.clone() else { return };
        let (c, p) = self.active_kanban_live();
        if self.kanban.open_new_task(&gateway, parent, from_triage, uuid::Uuid::new_v4().to_string(), c, p) {
            self.sync_kanban_new_task_inputs(cx);
            window.focus(&self.kanban_inputs.new_title.read(cx).focus_handle(cx), cx);
            cx.notify();
        }
    }
    fn submit_kanban_new_task(&mut self, cx: &mut Context<Self>) {
        let (c, p) = self.active_kanban_live();
        if let Some(eff) = self.kanban.submit_new_task(c, p) { self.sync_kanban_new_task_inputs(cx); self.dispatch_kanban(Some(eff), cx); cx.notify(); }
    }
    fn nudge_kanban(&mut self, cx: &mut Context<Self>) {
        let (Some(gw), (c, p)) = (self.gateway.clone(), self.active_kanban_live()) else { return };
        if let Some(eff) = self.kanban.begin_nudge(&gw, c, p) { self.dispatch_kanban(Some(eff), cx); cx.notify(); }
    }
    fn submit_kanban_comment(&mut self, cx: &mut Context<Self>) {
        let (c, p) = self.active_kanban_live();
        let eff = self.kanban.begin_reply(KanbanTaskAction::Comment, c, p);
        self.run_kanban_task_effect(eff, cx);
    }
    fn run_kanban_task_effect(&mut self, effect: Option<KanbanEffect>, cx: &mut Context<Self>) {
        if effect.is_some() { self.sync_kanban_comment_input(cx); self.dispatch_kanban(effect, cx); }
        cx.notify();
    }

    pub(super) fn kanban_sidebar_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (connected, paused) = self.active_kanban_live();
        if !self.kanban.button_shown(self.gateway.as_deref(), connected, paused) { return None; }
        let (open, needs) = (self.kanban.open, self.kanban.needs.total_count());
        let color = if open { theme::text() } else { theme::muted() };
        let aria: SharedString = match needs {
            0 => "Kanban".into(), 1 => "Kanban, 1 task needs you".into(),
            n => format!("Kanban, {n} tasks need you").into(),
        };
        Some(
            div().mx_3().mb(px(6.)).child(
                div().id("sidebar-kanban").role(gpui::Role::Button).aria_label(aria).aria_selected(open)
                    .focusable().tab_stop(true).focus_visible(|s| s.border_2().border_color(theme::accent()))
                    .px(px(10.)).py(px(6.)).rounded(px(8.)).border_1()
                    .border_color(if open { theme::accent_line() } else { theme::border() })
                    .bg(if open { theme::selected() } else { theme::surface_alt() })
                    .flex().items_center().gap_2().cursor_pointer()
                    .when(!open, |r| r.hover(|r| r.bg(theme::hover())).active(|r| r.bg(theme::selected())))
                    .child(theme::icon("square-kanban", 14., if open { theme::accent() } else { color }))
                    .child(div().flex_1().min_w_0().text_size(px(12.5))
                        .font_weight(if open { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(color).child("Kanban"))
                    .when(needs > 0, |r| r.child(
                        div().flex_none().px(px(6.)).py(px(1.)).rounded_full().bg(theme::accent())
                            .text_size(px(10.5)).line_height(px(13.)).font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::on_accent())
                            .child(if needs > 99 { "99+".into() } else { needs.to_string() })
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.kanban.open { this.close_kanban(cx); } else { this.open_kanban(window, cx); }
                    })),
            ).into_any_element(),
        )
    }

    fn kanban_need_row(&self, prefix: &'static str, idx: usize, need: &KanbanNeed, cx: &mut Context<Self>) -> AnyElement {
        let gw = need.gateway.as_deref().unwrap_or_default();
        let target = KanbanTaskTarget { gateway: gw.to_owned(), board: need.board.clone(), task_id: need.task_id.clone() };
        let gw_name = (self.gateways.len() > 1).then(|| self.gateways.iter().find(|g| g.id == gw).map(|g| g.name.clone())).flatten();
        let text = kanban_notification_text(need.clone(), gw_name);
        let sub = text.subtitle.map_or(text.title.clone(), |s| format!("{} · {s}", text.title));
        div().id((prefix, idx)).px_2().py(px(6.)).rounded(px(8.)).flex().flex_col().gap(px(1.))
            .cursor_pointer().hover(|el| el.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, window, cx| this.request_open_kanban_task(target.clone(), Some(window), cx)))
            .child(div().truncate().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme::text()).child(text.body))
            .child(div().truncate().text_size(px(11.)).text_color(theme::muted()).child(sub))
            .into_any_element()
    }

    /// Compact "Kanban · Needs you" section at the top of Chats, drafts-section pattern (D7).
    pub(super) fn push_kanban_needs_chats_section(&self, out: &mut Vec<AnyElement>, cx: &mut Context<Self>) {
        let count = self.kanban.needs.total_count();
        if count == 0 { return; }
        let key = "kanban-needs".to_owned();
        let open = !self.collapsed.contains(&key);
        let icon = Some(theme::icon("square-kanban", 11., theme::muted()).into_any_element());
        out.push(self.fold_header(key, icon, "Kanban · Needs you".into(), count, 0., cx).into_any_element());
        if !open { return; }
        for (idx, need) in self.kanban.needs.items().take(KANBAN_CHATS_PREVIEW_LIMIT).enumerate() {
            out.push(div().mx_2().child(self.kanban_need_row("chats-kanban-need", idx, need, cx)).into_any_element());
        }
        if count > KANBAN_CHATS_PREVIEW_LIMIT {
            out.push(
                div().id("chats-kanban-view-all").mx_2().px_2().py(px(3.)).text_xs()
                    .text_color(theme::accent()).underline().cursor_pointer()
                    .child(format!("View all {count}"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_kanban(window, cx)))
                    .into_any_element(),
            );
        }
    }

    pub(super) fn kanban_docked_detail(&self) -> bool {
        self.kanban.open && self.kanban.task.is_some() && kanban_detail_docked(f32::from(self.viewport.width))
    }

    pub(super) fn kanban_main_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = if self.kanban.task.is_some() && !kanban_detail_docked(f32::from(self.viewport.width)) {
            self.kanban_task_view(false, cx)
        } else {
            self.kanban_board_view(cx)
        };
        div().id("kanban-main").track_focus(&self.kanban_focus)
            .flex_1().min_w_0().h_full().flex().child(view).into_any_element()
    }

    fn kanban_board_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let (show_board, needs_count) = (self.kanban_shown(), self.kanban.needs.total_count());
        let state = show_board.then(|| self.gateway.as_deref().and_then(|id| self.kanban.gateway_state(id))).flatten();
        let (board, error) = (state.and_then(|s| s.board.as_ref()), state.and_then(|s| s.error.as_deref()));
        let nudging = state.is_some_and(|s| s.nudging);
        let can_refresh = show_board && !state.is_some_and(|s| s.refreshing);
        let header = header_bar().px_4()
            .child(theme::icon("square-kanban", 15., theme::accent()))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Kanban"))
            .children(state.and_then(|s| self.kanban_board_switcher(s, cx)))
            .child(div().flex_1())
            .when(show_board, |h| {
                h.child(action_btn("kanban-new-task", "New task", Some("plus"), BtnTone::Primary, true)
                    .on_click(cx.listener(|this, _, window, cx| this.open_kanban_new_task(None, false, window, cx))))
                .child(action_btn("kanban-nudge", if nudging { "Nudging…" } else { "Nudge" }, Some("zap"), BtnTone::Secondary, !nudging)
                    .tooltip(theme::tooltip("Nudge dispatcher"))
                    .when(!nudging, |b| b.on_click(cx.listener(|this, _, w, cx| { this.nudge_kanban(cx); this.refocus_kanban(w, cx); }))))
                .child(theme::icon_button("kanban-refresh", "refresh-cw", "Refresh board", false, can_refresh)
                    .when(can_refresh, |b| b.on_click(cx.listener(|this, _, w, cx| { this.refresh_kanban(true, cx); this.refocus_kanban(w, cx); }))))
            })
            .child(item("kanban-close", "Close".into(), false, true)
                .on_mouse_down(MouseButton::Left, theme::keep_press)
                .on_click(cx.listener(|this, _, _, cx| this.close_kanban(cx))));
        let needs_strip = (needs_count > 0).then(|| {
            let rows = self.kanban.needs.items().enumerate().map(|(i, e)| {
                div().rounded(px(8.)).border_1().border_color(theme::border()).bg(theme::surface())
                    .child(self.kanban_need_row("kanban-need", i, e, cx))
            });
            let list = div().id("kanban-needs-list").overflow_y_scroll().px_4().pb_2().flex().flex_col().gap(px(4.)).children(rows);
            let box_el = div().px_4().pt_2().pb_1().child(heading(format!("Needs you ({needs_count})")));
            if show_board {
                div().flex_none().border_b_1().border_color(theme::border()).bg(theme::surface_alt()).flex().flex_col().child(box_el).child(list.max_h(px(164.)))
            } else {
                div().flex_1().min_h_0().flex().flex_col().child(box_el).child(list.flex_1().min_h_0())
            }
        });
        if !show_board {
            return div().id("kanban-board").flex_1().min_w_0().h_full().flex().flex_col()
                .child(header)
                .child(needs_strip.map(IntoElement::into_any_element).unwrap_or_else(|| {
                    centered_box().child(muted("No Kanban tasks need you.")).into_any_element()
                }))
                .into_any_element();
        }
        let refresh_error = board.zip(error).map(|(_, msg)| {
            div().flex_none().px_4().py(px(6.)).border_b_1().border_color(theme::border())
                .bg(theme::danger_soft()).flex().items_center().justify_between().gap_2()
                .text_xs().text_color(theme::danger()).child(format!("Could not refresh: {msg}"))
                .child(item("kanban-retry-banner", "Retry".into(), false, can_refresh)
                    .when(can_refresh, |b| b.on_click(cx.listener(|this, _, _, cx| this.refresh_kanban(true, cx)))))
        });
        let board_notice = state.and_then(|s| s.notice.as_ref()).map(|notice| {
            let (bg, fg) = match notice {
                KanbanBoardNotice::Error(_) => (theme::danger_soft(), theme::danger()),
                KanbanBoardNotice::Warning(_) => (theme::warning_soft(), theme::warning()),
                KanbanBoardNotice::Dispatched(_) => (theme::surface_alt(), theme::text()),
            };
            div().flex_none().px_4().py(px(6.)).border_b_1().border_color(theme::border())
                .bg(bg).flex().items_center().justify_between().gap_2().text_xs().text_color(fg)
                .child(div().flex_1().min_w_0().child(format_board_notice(notice)))
                .child(theme::icon_button("kanban-notice-dismiss", "x", "Dismiss", false, true)
                    .on_click(cx.listener(|this, _, w, cx| {
                        if let Some(gw) = this.gateway.clone() { this.kanban.dismiss_board_notice(&gw); this.refocus_kanban(w, cx); cx.notify(); }
                    })))
        });
        let body = match (board, error) {
            (Some(board), _) => {
                let (received_at_ms, now) = (state.map_or(0, |s| s.board_received_at_ms), now_ms());
                let selected_task = self.kanban.task.as_ref().map(|t| t.current_id().to_owned());
                let cols = KANBAN_COLUMNS.iter().map(|key| {
                    let col = board.columns.iter().find(|c| c.key == *key);
                    self.kanban_column(key, col, board, received_at_ms, now, selected_task.as_deref(), show_board, cx)
                });
                div().id("kanban-columns").flex_1().min_h_0().min_w_0().overflow_x_scroll().restrict_scroll_to_axis()
                    .p_3().flex().gap_3().children(cols).into_any_element()
            }
            (None, Some(msg)) => centered_box()
                .child(div().text_sm().text_color(theme::danger()).child(format!("The board could not be read: {msg}")))
                .child(item("kanban-retry-initial", "Retry".into(), false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_kanban(true, cx))))
                .into_any_element(),
            (None, None) => centered_box().flex_row().text_sm().text_color(theme::muted())
                .child(theme::spinner(14., theme::muted())).child("Reading the board…").into_any_element(),
        };
        div().id("kanban-board").flex_1().min_w_0().h_full().flex().flex_col()
            .child(header).children(refresh_error).children(board_notice).children(needs_strip).child(body).into_any_element()
    }

    fn kanban_board_switcher(&self, state: &KanbanGatewayState, cx: &mut Context<Self>) -> Option<AnyElement> {
        if state.boards.is_empty() { return None; }
        let shown_slug = state.selected_board.as_deref().or(state.pinned_board.as_deref());
        let label = active_board_name(&state.boards, shown_slug);
        if state.boards.len() == 1 {
            return Some(div().text_sm().text_color(theme::muted()).child(format!("· {label}")).into_any_element());
        }
        let selected_slug = state.selected_board.clone();
        let trigger = div().id("kanban-board-switcher").role(gpui::Role::Button).aria_label("Switch Kanban board")
            .px_2().py(px(4.)).rounded(px(6.)).border_1().border_color(theme::border()).bg(theme::surface_alt())
            .flex().items_center().gap(px(5.)).text_xs().cursor_pointer().hover(|b| b.bg(theme::hover()))
            .on_mouse_down(MouseButton::Left, theme::keep_press)
            .child(label).child(theme::icon("chevron-down", 12., theme::muted()))
            .on_click(cx.listener(|this, _, _, cx| { this.kanban.toggle_menu(KanbanMenu::Board); cx.notify(); }));
        let menu = (self.kanban.open_menu == Some(KanbanMenu::Board)).then(|| {
            let rows = state.boards.iter().map(|info| {
                let target = board_slug_for_selection(info);
                theme::menu_row(
                    SharedString::from(format!("kanban-board/{}", info.slug)),
                    (target == selected_slug).then_some("check"),
                    format!("{} ({})", info.name, info.total),
                    true,
                ).on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(gw) = this.gateway.clone() {
                        let eff = this.kanban.select_board(&gw, target.clone(), this.connected, this.is_gateway_paused(&gw));
                        if eff.is_some() { this.kanban_poll = None; }
                        this.sync_kanban_comment_input(cx);
                        this.dispatch_kanban(eff, cx);
                        window.focus(&this.kanban_focus, cx);
                        cx.notify();
                    }
                }))
            });
            theme::popover(
                self.viewport, gpui::Anchor::TopLeft, gpui::point(px(0.), px(4.)), div().w(px(220.)).children(rows),
                cx.listener(|this, _, w, cx| { this.kanban.close_menus(); this.refocus_kanban(w, cx); cx.notify(); }),
            )
        });
        Some(div().flex().flex_col().child(trigger).children(menu).into_any_element())
    }

    #[allow(clippy::too_many_arguments)]
    fn kanban_column(
        &self, key: &'static str, column: Option<&KanbanColumn>, board: &KanbanBoard,
        received_at_ms: i64, now: i64, selected_task: Option<&str>, can_act: bool, cx: &mut Context<Self>,
    ) -> AnyElement {
        let cards = column.map_or(&[][..], |c| c.cards.as_slice());
        let mut items: Vec<AnyElement> = Vec::new();
        if cards.is_empty() {
            items.push(div().px_2().py_3().text_xs().text_color(theme::faint()).child("No cards here.").into_any_element());
        } else if key == KANBAN_IN_PROGRESS {
            for lane in kanban_lanes(cards, &board.assignees) {
                items.push(
                    div().pt_1().px_1().flex().items_center().justify_between()
                        .text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme::accent())
                        .child(lane.assignee.as_deref().unwrap_or("Unassigned").to_owned())
                        .child(div().text_xs().text_color(theme::muted()).child(lane.cards.len().to_string()))
                        .into_any_element(),
                );
                for card in &lane.cards {
                    let secs = kanban_run_seconds(card, board, received_at_ms, now);
                    items.push(self.kanban_card(card, secs, selected_task == Some(card.id.as_str()), cx));
                }
            }
        } else {
            items.extend(cards.iter().map(|c| self.kanban_card(c, None, selected_task == Some(c.id.as_str()), cx)));
        }
        div().w(px(264.)).flex_none().h_full().min_h_0().rounded(px(10.))
            .border_1().border_color(theme::border()).bg(theme::surface_alt()).flex().flex_col()
            .child(
                div().flex_none().px_3().py_2().border_b_1().border_color(theme::border())
                    .flex().items_center().justify_between().gap_2()
                    .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(kanban_status_label(key)))
                    .child(
                        div().flex().items_center().gap_1()
                            .when(key == "triage" && can_act, |row| {
                                row.child(theme::icon_button("kanban-triage-new", "plus", "New task in Triage", false, true)
                                    .size(px(22.))
                                    .on_click(cx.listener(|this, _, window, cx| this.open_kanban_new_task(None, true, window, cx))))
                            })
                            .child(div().px(px(6.)).py(px(1.)).rounded(px(99.)).bg(theme::surface())
                                .border_1().border_color(theme::border()).text_size(px(11.)).text_color(theme::muted())
                                .child(cards.len().to_string())),
                    ),
            )
            .child(div().id(SharedString::from(format!("kanban-col/{key}")))
                .flex_1().min_h_0().overflow_y_scroll().restrict_scroll_to_axis().p_2().flex().flex_col().gap_2().children(items))
            .into_any_element()
    }

    fn kanban_card(&self, card: &KanbanCard, run_seconds: Option<i64>, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let task_id = card.id.clone();
        let title = if card.title.trim().is_empty() { card.id.clone() } else { card.title.clone() };
        let mut meta: Vec<AnyElement> = Vec::new();
        if let Some(a) = &card.assignee { meta.push(div().child(a.clone()).into_any_element()); }
        if card.priority != 0 { meta.push(div().child(format!("P{}", card.priority)).into_any_element()); }
        if let Some(p) = card.progress { meta.push(div().child(format!("{}/{}", p.done, p.total)).into_any_element()); }
        if card.comment_count > 0 { meta.push(icon_meta("message-square", card.comment_count.to_string(), theme::muted())); }
        if card.warning_count > 0 { meta.push(icon_meta("triangle-alert", card.warning_count.to_string(), theme::danger())); }
        if let Some(s) = run_seconds { meta.push(icon_meta("clock", format_kanban_duration(s), theme::accent())); }

        div().id(SharedString::from(format!("kanban-card/{}", card.id)))
            .p(px(10.)).rounded(px(8.)).border_1()
            .border_color(if selected { theme::accent_line() } else { theme::border() })
            .bg(if selected { theme::selected() } else { theme::surface() })
            .flex().flex_col().gap(px(6.)).cursor_pointer().when(!selected, |c| c.hover(|c| c.bg(theme::hover())))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(gw) = this.gateway.clone() {
                    let eff = this.kanban.open_task(&gw, task_id.clone(), this.connected, this.is_gateway_paused(&gw));
                    this.withdraw_open_kanban_task_notification();
                    if !this.kanban_should_poll() { this.kanban_poll = None; }
                    this.sync_kanban_comment_input(cx);
                    this.dispatch_kanban(eff, cx);
                    window.focus(&this.kanban_focus, cx);
                    cx.notify();
                }
            }))
            .child(div().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).child(title))
            .when(!meta.is_empty(), |el| el.child(div().flex().flex_wrap().items_center().gap_2().text_size(px(11.5)).text_color(theme::muted()).children(meta)))
            .when_some(card.latest_summary.as_ref(), |el, s| el.child(div().text_size(px(11.5)).line_height(px(16.)).text_color(theme::muted()).child(s.clone())))
            .into_any_element()
    }

    pub(super) fn kanban_task_view(&self, docked: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(drawer) = &self.kanban.task else { return div().into_any_element() };
        let loaded = drawer.loaded_task();
        let busy = drawer.pending_action.is_some();
        let (connected, paused) = self.active_kanban_live();
        let can_act = connected && !paused
            && self.kanban.gateway_state(&drawer.gateway_id).is_some_and(|g| g.availability == KanbanAvailability::Available);
        let title = match loaded {
            Some(d) if !d.task.title.trim().is_empty() => d.task.title.clone(),
            _ => drawer.current_id().to_owned(),
        };
        let back_label = if drawer.stack.len() > 1 { "← Back" } else { "← Board" };
        let overflow = loaded.filter(|_| can_act).map(|d| self.kanban_task_overflow(drawer, d, cx));
        let header = header_bar().px_3()
            .when(!docked || drawer.stack.len() > 1, |h| {
                h.child(item("kanban-task-back", back_label.into(), false, true)
                    .on_mouse_down(MouseButton::Left, theme::keep_press)
                    .on_click(cx.listener(|this, _, window, cx| this.close_kanban_task(window, cx))))
            })
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(theme::icon_button("kanban-task-refresh", "refresh-cw", "Reload task", false, !busy && can_act)
                .when(!busy && can_act, |b| b.on_click(cx.listener(|this, _, _, cx| this.reload_kanban_task(cx)))))
            .children(overflow)
            .when(docked, |h| {
                h.child(theme::icon_button("kanban-task-close", "x", "Close detail (Esc)", false, true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.kanban.dismiss_task() {
                            this.sync_kanban_comment_input(cx);
                            if this.kanban_should_poll() && this.kanban_poll.is_none() { this.refresh_kanban(false, cx); }
                            window.focus(&this.kanban_focus, cx);
                            cx.notify();
                        }
                    })))
            });
        let status_banner = (loaded.is_some() || busy).then(|| self.kanban_task_status_banner(drawer)).flatten();
        let content = match &drawer.detail {
            TaskLoadState::Loading => centered_box().flex_row().text_sm().text_color(theme::muted())
                .child(theme::spinner(14., theme::muted())).child("Loading task…").into_any_element(),
            TaskLoadState::Failed(msg) => centered_box()
                .child(div().text_sm().text_color(theme::danger()).child(if msg == KANBAN_TASK_UNAVAILABLE { msg.clone() } else { format!("The task could not be read: {msg}") }))
                .child(item("kanban-task-retry", "Retry".into(), false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.reload_kanban_task(cx))))
                .into_any_element(),
            TaskLoadState::Loaded(detail) => self.kanban_task_body(drawer, detail, can_act, cx),
        };
        let comment_footer = loaded.filter(|_| can_act).map(|detail| {
            let (can_send, actions) = (drawer.can_send_comment(), kanban_task_actions(&detail.task.status));
            let btn = |id, label, icon, tone, action| action_btn(id, label, Some(icon), tone, can_send)
                .when(can_send, |b| b.on_click(cx.listener(move |this, _, w, cx| {
                    let (c, p) = this.active_kanban_live();
                    let eff = this.kanban.begin_reply(action, c, p);
                    this.run_kanban_task_effect(eff, cx);
                    this.refocus_kanban(w, cx);
                })));
            div().flex_none().px_3().py_2().border_t_1().border_color(theme::border()).bg(theme::surface())
                .flex().flex_col().gap_2().child(self.kanban_inputs.comment.clone()).child(
                    div().flex().flex_wrap().items_center().justify_end().gap_2()
                        .child(btn("kanban-comment-send", "Send", "send", BtnTone::Primary, KanbanTaskAction::Comment))
                        .when(actions.can_reply_and_resume, |r| r.child(btn("kanban-reply-resume", "Reply & resume", "reply", BtnTone::Secondary, KanbanTaskAction::ReplyAndResume)))
                        .when(actions.can_request_changes, |r| r.child(btn("kanban-request-changes", "Request changes", "rotate-ccw", BtnTone::Secondary, KanbanTaskAction::RequestChanges))),
                )
        });
        let container = div().id("kanban-task-detail").h_full().min_w_0().flex().flex_col()
            .child(header).children(status_banner).child(content).children(comment_footer);
        if docked {
            container.w(px(DETAIL_PANE_WIDTH)).flex_none().border_l_1().border_color(theme::border()).bg(theme::surface_alt()).into_any_element()
        } else {
            container.flex_1().into_any_element()
        }
    }

    fn kanban_task_overflow(&self, drawer: &KanbanTaskDrawer, detail: &KanbanTaskDetail, cx: &mut Context<Self>) -> AnyElement {
        let (busy, actions) = (drawer.pending_action.is_some(), kanban_task_actions(&detail.task.status));
        let task_link = KanbanLinkedTask {
            id: detail.task.id.clone(),
            title: Some(if detail.task.title.trim().is_empty() { detail.task.id.clone() } else { detail.task.title.clone() }),
            status: Some(detail.task.status.clone()),
        };
        let open = self.kanban.open_menu == Some(KanbanMenu::Task);
        let trigger = theme::icon_button("kanban-task-more", "ellipsis", "Task actions", open, !busy)
            .when(!busy, |b| b.on_click(cx.listener(|this, _, _, cx| { this.kanban.toggle_menu(KanbanMenu::Task); cx.notify(); })));
        let menu = open.then(|| {
            let mut rows: Vec<AnyElement> = Vec::new();
            if actions.can_reassign {
                rows.push(theme::menu_row("kanban-action-reassign", Some("user"), "Reassign", !busy)
                    .when(!busy, |r| r.on_click(cx.listener(|this, _, w, cx| { this.kanban.open_reassign_modal(); this.refocus_kanban(w, cx); cx.notify(); }))).into_any_element());
            }
            if actions.can_decompose {
                let en = !busy && !drawer.needs_reload_before_retry;
                rows.push(theme::menu_row("kanban-action-decompose", Some("git-branch"), "Decompose", en)
                    .when(en, |r| r.on_click(cx.listener(|this, _, w, cx| {
                        let (c, p) = this.active_kanban_live();
                        let eff = this.kanban.begin_decompose(c, p);
                        this.run_kanban_task_effect(eff, cx);
                        this.refocus_kanban(w, cx);
                    }))).into_any_element());
            }
            if actions.can_add_child {
                rows.push(theme::menu_row("kanban-action-add-child", Some("plus"), "Add child task", !busy)
                    .when(!busy, |r| r.on_click(cx.listener(move |this, _, w, cx| this.open_kanban_new_task(Some(task_link.clone()), false, w, cx)))).into_any_element());
            }
            let (del_en, del_label) = (actions.can_delete && !busy, if actions.delete_blocked_by_running { "Delete (Stop worker first)" } else { "Delete" });
            rows.push(theme::menu_row("kanban-action-delete", Some("trash-2"), del_label, del_en)
                .when(del_en, |r| r.text_color(theme::danger()).on_click(cx.listener(|this, _, w, cx| { this.kanban.open_delete_confirm(); this.refocus_kanban(w, cx); cx.notify(); }))).into_any_element());
            theme::popover(self.viewport, gpui::Anchor::TopRight, gpui::point(px(28.), px(4.)), div().w(px(220.)).children(rows),
                cx.listener(|this, _, w, cx| { this.kanban.close_menus(); this.refocus_kanban(w, cx); cx.notify(); }))
        });
        div().flex().flex_col().child(trigger).children(menu).into_any_element()
    }

    fn kanban_task_status_banner(&self, drawer: &KanbanTaskDrawer) -> Option<AnyElement> {
        let (busy, error, notice) = (drawer.pending_action.is_some(), format_task_error(drawer), drawer.action_notice.as_ref());
        if !busy && error.is_none() && notice.is_none() { return None; }
        Some(div().flex_none().px_3().py_2().border_b_1().border_color(theme::border()).bg(theme::surface()).flex().flex_col().gap_1().text_xs()
            .when(busy, |col| col.child(div().flex().items_center().gap_2().text_color(theme::muted()).child(theme::spinner(12., theme::muted())).child("Working…")))
            .when_some(error, |col, msg| col.child(div().text_color(theme::danger()).child(msg)))
            .when_some(notice, |col, n| {
                let color = if matches!(n, KanbanTaskNotice::Warning(_) | KanbanTaskNotice::SavedRefreshFailed(_)) { theme::warning() } else { theme::accent() };
                col.child(div().text_color(color).child(format_task_notice(n)))
            }).into_any_element())
    }

    fn kanban_task_body(
        &self, drawer: &KanbanTaskDrawer, detail: &KanbanTaskDetail, can_act: bool, cx: &mut Context<Self>,
    ) -> AnyElement {
        let (task, now) = (&detail.task, now_ms());
        let title = if task.title.trim().is_empty() { task.id.clone() } else { task.title.clone() };
        let mut facts = vec![format!("Status: {}", kanban_status_label(&task.status))];
        if let Some(a) = &task.assignee { facts.push(format!("Assignee: {a}")); }
        if let Some(t) = &task.tenant { facts.push(format!("Tenant: {t}")); }
        if task.priority != 0 { facts.push(format!("Priority: P{}", task.priority)); }
        if task.status == "blocked"
            && let Some(k) = task.block_kind.as_deref().filter(|s| !s.trim().is_empty())
        {
            facts.push(format!("Blocked: {k}"));
        }

        let actions = kanban_task_actions(&task.status);
        let busy = drawer.pending_action.is_some();
        let primary_btn = can_act.then_some(actions.primary).flatten().map(|primary| {
            let enabled = !busy && !(drawer.needs_reload_before_retry && primary == KanbanTaskAction::Specify);
            let (label, icon, tone, op): (&str, Option<&str>, BtnTone, Option<fn(&mut KanbanState, bool, bool) -> Option<KanbanEffect>>) = match primary {
                KanbanTaskAction::Unblock => ("Unblock", Some("play"), BtnTone::Primary, Some(KanbanState::begin_unblock)),
                KanbanTaskAction::Approve => ("Approve", Some("check"), BtnTone::Primary, Some(KanbanState::begin_approve_check)),
                KanbanTaskAction::Specify => ("Specify", Some("sparkles"), BtnTone::Primary, Some(KanbanState::begin_specify)),
                KanbanTaskAction::StopWorker => ("Stop worker", Some("stop"), BtnTone::Danger, None),
                _ => return action_btn("kanban-primary-action", "Working…", None, BtnTone::Secondary, false),
            };
            action_btn("kanban-primary-action", label, icon, tone, enabled).when(enabled, |b| b.on_click(cx.listener(move |this, _, w, cx| {
                if let Some(op) = op {
                    let (c, p) = this.active_kanban_live();
                    let eff = op(&mut this.kanban, c, p);
                    this.run_kanban_task_effect(eff, cx);
                } else {
                    this.kanban.open_stop_confirm();
                    cx.notify();
                }
                this.refocus_kanban(w, cx);
            })))
        });

        let body: AnyElement = match task.body.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(src) => markdown::prose(src, At { scope: SharedString::from(format!("kanban-task-{}", task.id)), block: (0, 0) }).into_any_element(),
            None => muted("No description.").into_any_element(),
        };
        div().id("kanban-task-scroll").flex_1().min_h_0().overflow_y_scroll().p_4().flex().flex_col().gap_3()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.kanban_focus, cx)))
            .child(
                div().flex().flex_col().gap_1()
                    .child(div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().font_family(theme::FONT_MONO).text_xs().text_color(theme::faint()).child(task.id.clone()))
                    .child(div().pt_1().flex().flex_wrap().gap_2().children(facts.into_iter().map(|fact| {
                        div().px_2().py(px(2.)).rounded(px(6.)).bg(theme::surface()).border_1()
                            .border_color(theme::border()).text_xs().text_color(theme::muted()).child(fact)
                    }))),
            )
            .when_some(primary_btn, |col, btn| col.child(div().flex().items_center().gap_2().child(btn)))
            .when_some(task.last_failure_error.as_ref(), |col, err| {
                col.child(div().p_2().rounded(px(6.)).bg(theme::danger_soft()).text_xs().text_color(theme::danger()).child(err.clone()))
            })
            .child(body)
            .when_some(task.latest_summary.as_ref(), |col, s| col.child(section_divider("Latest handoff")).child(div().text_sm().child(s.clone())))
            .when_some(task.result.as_ref(), |col, r| col.child(section_divider("Result")).child(div().text_sm().child(r.clone())))
            .when(!detail.parents.is_empty(), |col| col.child(section_divider("Parents")).children(detail.parents.iter().map(|l| self.kanban_linked_row("parent", l, cx))))
            .when(!detail.children.is_empty(), |col| col.child(section_divider("Children")).children(detail.children.iter().map(|l| self.kanban_linked_row("child", l, cx))))
            .when(!detail.comments.is_empty(), |col| {
                col.child(section_divider("Comments")).children(detail.comments.iter().map(|c| {
                    let mut meta = Vec::new();
                    if !c.author.trim().is_empty() { meta.push(c.author.clone()); }
                    if c.created_at > 0 { meta.push(since(c.created_at as u64)); }
                    card_box().flex().flex_col().gap_1()
                        .when(!meta.is_empty(), |el| el.child(div().text_xs().text_color(theme::muted()).child(meta.join(" · "))))
                        .child(div().text_sm().child(c.body.clone()))
                }))
            })
            .when(!detail.runs.is_empty(), |col| col.child(section_divider("Run history")).children(detail.runs.iter().map(|r| kanban_run_row(r, now))))
            .when(!detail.attachments.is_empty(), |col| {
                col.child(section_divider("Attachments")).children(detail.attachments.iter().map(|f| {
                    let mut parts = vec![f.filename.clone(), format_attachment_size(f.size)];
                    if let Some(by) = &f.uploaded_by { parts.push(by.clone()); }
                    card_box().py(px(5.)).flex().items_center().gap_2().text_xs()
                        .child(theme::icon("paperclip", 12., theme::muted()))
                        .child(div().flex_1().min_w_0().truncate().child(parts.join(" · ")))
                }))
            })
            .into_any_element()
    }

    fn kanban_linked_row(&self, group: &'static str, link: &KanbanLinkedTask, cx: &mut Context<Self>) -> AnyElement {
        let id = link.id.clone();
        let label = link.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(&link.id).to_owned();
        card_box().id(SharedString::from(format!("kanban-link/{group}/{}", link.id)))
            .px(px(10.)).py(px(7.)).flex().items_center().justify_between().gap_2()
            .cursor_pointer().hover(|row| row.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, window, cx| {
                let (connected, paused) = this.active_kanban_live();
                let eff = this.kanban.open_linked_task(id.clone(), connected, paused);
                this.sync_kanban_comment_input(cx);
                this.dispatch_kanban(eff, cx);
                window.focus(&this.kanban_focus, cx);
                cx.notify();
            }))
            .child(div().flex_1().min_w_0().truncate().text_sm().child(label))
            .when_some(link.status.as_deref(), |row, s| {
                row.child(div().flex_none().text_xs().text_color(theme::muted()).child(kanban_status_label(s).to_owned()))
            })
            .into_any_element()
    }

    // MARK: - In-window modals (New task, Reassign, Confirmations)

    pub(super) fn kanban_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(modal) = &self.kanban.modal {
            return Some(self.kanban_task_modal(modal, cx));
        }
        self.kanban.new_task.as_ref()
            .filter(|f| self.gateway.as_deref() == Some(f.gateway_id.as_str()))
            .map(|form| self.kanban_new_task_modal(form, cx))
    }

    fn kanban_task_modal(&self, modal: &KanbanModal, cx: &mut Context<Self>) -> AnyElement {
        match &modal.kind {
            KanbanModalKind::ConfirmApprove => self.kanban_confirm_modal(
                "kanban-confirm-approve", "Approve task?", "Mark this review task done?".into(),
                "Approve", BtnTone::Primary, |this, c, p| this.kanban.begin_approve(c, p), cx,
            ),
            KanbanModalKind::ConfirmStopWorker => self.kanban_confirm_modal(
                "kanban-confirm-stop", "Stop worker?", "Stop the running worker and return this task to the queue?".into(),
                "Stop worker", BtnTone::Danger, |this, c, p| this.kanban.begin_reclaim(c, p), cx,
            ),
            KanbanModalKind::ConfirmDelete => self.kanban_confirm_modal(
                "kanban-confirm-delete", "Delete task?",
                "This permanently removes the task, its comments and run history; tasks waiting on it stop waiting.".into(),
                "Delete", BtnTone::Danger, |this, c, p| this.kanban.begin_delete(c, p), cx,
            ),
            KanbanModalKind::ConfirmRunningReassign { assignee } => {
                let target = assignee.clone();
                let body = target.as_deref().map_or_else(
                    || "Stop the running worker and unassign this task?".into(),
                    |n| format!("Stop the running worker and reassign this task to {n}?"),
                );
                self.kanban_confirm_modal(
                    "kanban-confirm-reassign-running", "Stop worker and reassign?", body,
                    "Stop and reassign", BtnTone::Danger, move |this, c, p| this.kanban.begin_reassign(target.clone(), true, c, p), cx,
                )
            }
            KanbanModalKind::Reassign { current, .. } => {
                let mut names: Vec<String> = self.kanban.gateway_state(&modal.gateway_id)
                    .and_then(|g| g.board.as_ref()).map(|b| b.assignees.clone()).unwrap_or_default();
                if let Some(cur) = current { names.push(cur.clone()); }
                names.retain(|n| !n.trim().is_empty());
                names.sort();
                names.dedup();
                let rows = std::iter::once(None).chain(names.into_iter().map(Some)).map(|opt| {
                    let selected = opt.as_deref() == current.as_deref();
                    let label = opt.clone().unwrap_or_else(|| "Unassigned".into());
                    let id = SharedString::from(opt.as_deref().map_or_else(|| "kanban-reassign-none".into(), |n| format!("kanban-reassign-opt/{n}")));
                    theme::menu_row(id, selected.then_some("check"), label, true).on_click(cx.listener(move |this, _, window, cx| {
                        let (c, p) = this.active_kanban_live();
                        let eff = this.kanban.pick_reassign_option(opt.clone(), c, p);
                        this.run_kanban_task_effect(eff, cx);
                        this.refocus_kanban(window, cx);
                    }))
                });
                modal_backdrop("kanban-reassign-backdrop")
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| this.close_kanban_modal(w, cx)))
                    .child(modal_card("kanban-reassign-modal", 340.).p_4().gap_3()
                        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("Reassign task"))
                        .child(div().id("kanban-reassign-list").max_h(px(280.)).overflow_y_scroll().flex().flex_col().gap(px(2.)).children(rows))
                        .child(div().flex().justify_end().child(
                            action_btn("kanban-reassign-cancel", "Cancel", None, BtnTone::Secondary, true)
                                .on_click(cx.listener(|this, _, w, cx| this.close_kanban_modal(w, cx))),
                        )))
                    .into_any_element()
            }
        }
    }

    fn kanban_confirm_modal(
        &self, id: &'static str, title: &'static str, body: String, confirm_label: &'static str, tone: BtnTone,
        run: impl Fn(&mut Desktop, bool, bool) -> Option<KanbanEffect> + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        modal_backdrop("kanban-confirm-backdrop")
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| this.close_kanban_modal(w, cx)))
            .child(modal_card(id, 400.).p_4().gap_3()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_sm().text_color(theme::muted()).child(body))
                .child(div().pt_1().flex().items_center().justify_end().gap_2()
                    .child(action_btn("kanban-confirm-cancel", "Cancel", None, BtnTone::Secondary, true)
                        .on_click(cx.listener(|this, _, w, cx| this.close_kanban_modal(w, cx))))
                    .child(action_btn("kanban-confirm-ok", confirm_label, None, tone, true)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let (c, p) = this.active_kanban_live();
                            let eff = run(this, c, p);
                            this.run_kanban_task_effect(eff, cx);
                            window.focus(&this.kanban_focus, cx);
                        })))))
            .into_any_element()
    }

    fn kanban_new_task_modal(&self, form: &KanbanNewTaskForm, cx: &mut Context<Self>) -> AnyElement {
        let (enabled, can_submit) = (!form.submitting, form.can_submit());
        let field_box = |label: &'static str, child: AnyElement| {
            div().flex().flex_col().gap_1()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme::muted()).child(label))
                .child(child)
        };
        let picker = |id: &'static str, list_id: &'static str, value: String, menu: KanbanMenu, rows: Vec<AnyElement>, cx: &mut Context<Self>| {
            let open = enabled && self.kanban.open_menu == Some(menu);
            div().flex().flex_col().gap_1()
                .child(div().id(id).role(gpui::Role::Button).px_3().py(px(6.)).rounded(px(7.)).border_1()
                    .border_color(theme::border()).bg(theme::surface_alt()).flex().items_center().justify_between().gap_2().text_sm()
                    .when(enabled, |b| b.cursor_pointer().hover(|s| s.bg(theme::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| { this.kanban.toggle_menu(menu); cx.notify(); })))
                    .when(!enabled, |b| b.opacity(0.5))
                    .child(div().flex_1().min_w_0().truncate().child(value))
                    .child(theme::icon(if open { "chevron-up" } else { "chevron-down" }, 13., theme::muted())))
                .when(open, |col| col.child(div().id(list_id).max_h(px(140.)).overflow_y_scroll().p_1()
                    .rounded(px(8.)).border_1().border_color(theme::border()).bg(theme::surface_alt()).flex().flex_col().children(rows)))
                .into_any_element()
        };
        let assignee_rows: Vec<AnyElement> = std::iter::once(None).chain(form.assignees.iter().cloned().map(Some)).map(|opt| {
            let label = opt.clone().unwrap_or_else(|| "Unassigned".into());
            let id = SharedString::from(opt.as_deref().map_or_else(|| "kanban-new-assignee-none".into(), |n| format!("kanban-new-assignee/{n}")));
            theme::menu_row(id, (opt.as_deref() == form.assignee.as_deref()).then_some("check"), label, true)
                .on_click(cx.listener(move |this, _, w, cx| { this.kanban.update_new_task(|f| f.assignee = opt.clone()); this.kanban.close_menus(); this.refocus_kanban(w, cx); cx.notify(); }))
                .into_any_element()
        }).collect();
        let parent_rows: Vec<AnyElement> = std::iter::once(None).chain(form.parent_candidates.iter().map(|c| {
            Some((c.id.clone(), c.title.clone().unwrap_or_else(|| c.id.clone())))
        })).map(|opt| {
            let sel = opt.as_ref().map(|(id, _)| id.as_str()) == form.parent_id.as_deref();
            let label = opt.as_ref().map_or_else(|| "None".into(), |(_, t)| t.clone());
            let id = SharedString::from(opt.as_ref().map_or_else(|| "kanban-new-parent-none".into(), |(id, _)| format!("kanban-new-parent/{id}")));
            theme::menu_row(id, sel.then_some("check"), label, true).on_click(cx.listener(move |this, _, w, cx| {
                let next = opt.clone();
                this.kanban.update_new_task(|f| (f.parent_id, f.parent_title) = next.map_or((None, None), |(i, t)| (Some(i), Some(t))));
                this.kanban.close_menus();
                this.refocus_kanban(w, cx);
                cx.notify();
            })).into_any_element()
        }).collect();
        let assignee_field = picker("kanban-new-assignee", "kanban-new-assignee-list", form.assignee.as_deref().unwrap_or("Unassigned").to_owned(), KanbanMenu::NewAssignee, assignee_rows, cx);
        let parent_field = picker("kanban-new-parent", "kanban-new-parent-list", form.parent_title.as_deref().or(form.parent_id.as_deref()).unwrap_or("None").to_owned(), KanbanMenu::NewParent, parent_rows, cx);
        let tenant_field = div().flex().flex_col().gap_1()
            .child(self.kanban_inputs.new_tenant.clone())
            .when(!form.tenants.is_empty() && enabled, |col| {
                col.child(div().flex().flex_wrap().gap_1().children(form.tenants.iter().map(|t| {
                    let pick = t.clone();
                    div().id(SharedString::from(format!("kanban-tenant/{t}")))
                        .px_2().py(px(2.)).rounded(px(6.)).border_1().border_color(theme::border())
                        .bg(theme::surface_alt()).text_xs().text_color(theme::muted()).cursor_pointer().hover(|s| s.bg(theme::hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.kanban.update_new_task(|f| f.tenant = pick.clone());
                            this.sync_kanban_new_task_inputs(cx);
                            cx.notify();
                        })).child(t.clone())
                })))
            }).into_any_element();

        modal_backdrop("kanban-new-task-backdrop")
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| this.close_kanban_new_task(w, cx)))
            .child(modal_card("kanban-new-task-modal", 460.).max_h(px(620.).min((self.viewport.height - px(48.)).max(px(240.))))
                .child(div().flex_none().px_4().py_3().border_b_1().border_color(theme::border()).flex().items_center().justify_between()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("New task"))
                    .child(theme::icon_button("kanban-new-close", "x", "Close", false, enabled)
                        .when(enabled, |b| b.on_click(cx.listener(|this, _, w, cx| this.close_kanban_new_task(w, cx))))))
                .child(div().id("kanban-new-task-body").flex_1().min_h_0().overflow_y_scroll().p_4().flex().flex_col().gap_3()
                    .child(field_box("Title", self.kanban_inputs.new_title.clone().into_any_element()))
                    .child(field_box("Description", self.kanban_inputs.new_body.clone().into_any_element()))
                    .child(field_box("Assignee", assignee_field))
                    .child(field_box("Tenant", tenant_field))
                    .child(div().flex().items_center().justify_between()
                        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme::muted()).child("Priority"))
                        .child(div().flex().items_center().gap_2()
                            .child(action_btn("kanban-priority-dec", "−", None, BtnTone::Secondary, enabled)
                                .when(enabled, |b| b.on_click(cx.listener(|this, _, _, cx| { this.kanban.update_new_task(|f| f.priority -= 1); cx.notify(); }))))
                            .child(div().w(px(32.)).text_center().text_sm().font_family(theme::FONT_MONO).child(form.priority.to_string()))
                            .child(action_btn("kanban-priority-inc", "+", None, BtnTone::Secondary, enabled)
                                .when(enabled, |b| b.on_click(cx.listener(|this, _, _, cx| { this.kanban.update_new_task(|f| f.priority += 1); cx.notify(); }))))))
                    .child(field_box("Depends on (parent)", parent_field))
                    .child(div().flex().items_center().justify_between()
                        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme::muted()).child("Start in triage"))
                        .child(action_btn("kanban-new-triage", if form.triage { "On" } else { "Off" }, form.triage.then_some("check"), if form.triage { BtnTone::Primary } else { BtnTone::Secondary }, enabled)
                            .when(enabled, |b| b.on_click(cx.listener(|this, _, _, cx| { this.kanban.update_new_task(|f| f.triage = !f.triage); cx.notify(); })))))
                    .when_some(form.error.as_ref(), |col, err| {
                        col.child(div().p_2().rounded(px(6.)).bg(theme::danger_soft()).text_xs().text_color(theme::danger()).child(err.clone()))
                    }))
                .child(div().flex_none().px_4().py_3().border_t_1().border_color(theme::border()).flex().items_center().justify_end().gap_2()
                    .child(action_btn("kanban-new-cancel", "Cancel", None, BtnTone::Secondary, enabled)
                        .when(enabled, |b| b.on_click(cx.listener(|this, _, w, cx| this.close_kanban_new_task(w, cx)))))
                    .child(action_btn("kanban-new-submit", if form.submitting { "Creating…" } else { "Create" }, None, BtnTone::Primary, can_submit)
                        .when(can_submit, |b| b.on_click(cx.listener(|this, _, w, cx| { this.submit_kanban_new_task(cx); this.refocus_kanban(w, cx); }))))))
            .into_any_element()
    }
}
