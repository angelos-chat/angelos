//! What the window takes from the store and gives back to it: folds, the sidebar's tab and the
//! window's place; and the chat lists and messages read last time, shown while the gateway is
//! asked again.

use gpui::{App, Context, Pixels, Window, WindowBounds, WindowOptions, point, px, size};
use hermes_core::models::{ProfileSessions, TranscriptMessage};

use super::{Desktop, Tab};
use crate::{store, transcript::Transcript};

/// Where and how large the window was left, if that screen is still there.
pub fn restore_window(options: &mut WindowOptions, saved: Option<&store::Window>, cx: &App) {
    let Some(saved) = saved else { return };
    let minimum = options.window_min_size.unwrap_or_default();
    if px(saved.width) < minimum.width || px(saved.height) < minimum.height {
        return;
    }
    let display = cx.displays().into_iter().find(|display| {
        display.uuid().ok().map(|uuid| uuid.to_string()).as_ref() == saved.display.as_ref()
    });
    let size = size(px(saved.width), px(saved.height));
    options.window_bounds = Some(WindowBounds::Windowed(match display {
        Some(display) => {
            options.display_id = Some(display.id());
            gpui::Bounds {
                origin: point(px(saved.x), px(saved.y)),
                size,
            }
        }
        // Its screen is gone: the same size, in the middle of this one.
        None => gpui::Bounds::centered(None, size, cx),
    }));
}

fn number(pixels: Pixels) -> f32 {
    f32::from(pixels).round()
}

impl Desktop {
    pub(super) fn recall(&mut self, state: store::State) {
        self.collapsed = state.collapsed.iter().cloned().collect();
        self.todos_folded = !state.todos_open;
        self.bots_hidden_open = state.hidden_bots_open;
        self.tab = Tab::named(&state.tab);
        self.window_place = state.window.clone();
        self.picks = state.picks.clone();
        self.remembered = state;
    }

    /// Writes the state when something in it changed.
    /// Saves the window state a little later, once for any number of changes in between.
    pub(super) fn remember_soon(&mut self, cx: &mut Context<Self>) {
        if self.remembering.is_some() {
            return;
        }
        self.remembering = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.remembering = None;
                this.remember(cx);
            });
        }));
    }

    pub(super) fn remember(&mut self, cx: &App) {
        let state = store::State {
            window: self.window_place.clone(),
            collapsed: self.collapsed.iter().cloned().collect(),
            tab: self.tab.label().to_owned(),
            todos_open: !self.todos_folded,
            hidden_bots_open: self.bots_hidden_open,
            hide_nous_models: self.hide_nous_models,
            picks: self.picks.clone(),
            trusted_sites: crate::links::trusted(cx).into_iter().collect(),
            notifications: self.notification_prefs,
            bot_relay: self.bot_relay,
        };
        if state != self.remembered {
            self.store.save_state(&state);
            self.remembered = state;
        }
    }

    pub fn window_moved(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.viewport = window.viewport_size();
        self.sync_kanban_poll_for_viewport(f32::from(self.viewport.width), cx);
        // Full screen and zoomed windows keep the place they will return to.
        let WindowBounds::Windowed(bounds) = window.window_bounds() else {
            return;
        };
        self.window_place = Some(store::Window {
            x: number(bounds.origin.x),
            y: number(bounds.origin.y),
            width: number(bounds.size.width),
            height: number(bounds.size.height),
            display: window
                .display(cx)
                .and_then(|display| display.uuid().ok())
                .map(|uuid| uuid.to_string()),
        });
        cx.notify();
    }

    fn pick_key(&self) -> String {
        format!("{}/{}", self.chat.gateway, self.chat.id)
    }

    /// Notes what was picked for the shown chat.
    pub(super) fn pick(&mut self, change: impl FnOnce(&mut store::Pick)) {
        let key = self.pick_key();
        let entry = self.picks.entry(key).or_default();
        change(entry);
    }

    /// What the gateway reports wins; what it leaves out comes from the pick made here.
    pub(super) fn apply_picks(&mut self, effort: Option<String>, fast: Option<bool>) {
        let key = self.pick_key();
        let kept = self.picks.get_mut(&key).map(|pick| {
            if effort.is_some() {
                pick.effort = effort.clone();
            }
            if fast.is_some() {
                pick.fast = fast;
            }
            pick.clone()
        });
        let kept = kept.unwrap_or_default();
        self.chat.effort = effort.or(kept.effort);
        self.chat.fast = fast.or(kept.fast).unwrap_or(false);
    }

    pub(super) fn keep_lists(
        &self,
        gateway: &str,
        lists: &[ProfileSessions],
        cx: &mut Context<Self>,
    ) {
        let (store, gateway, lists) = (self.store.clone(), gateway.to_owned(), lists.to_vec());
        cx.background_executor()
            .spawn(async move { store.save_lists(&gateway, &lists) })
            .detach();
    }

    pub(super) fn keep_messages(
        &self,
        gateway: &str,
        id: &str,
        messages: &[TranscriptMessage],
        cx: &mut Context<Self>,
    ) {
        let (store, gateway) = (self.store.clone(), gateway.to_owned());
        let (id, messages) = (id.to_owned(), messages.to_vec());
        cx.background_executor()
            .spawn(async move { store.save_messages(&gateway, &id, &messages) })
            .detach();
    }

    /// The messages a chat held when last read, to look at while it loads.
    pub(super) fn preview(&self, gateway: &str, id: &str) -> Option<Transcript> {
        let messages = self.store.messages(gateway, id)?;
        if messages.is_empty() {
            return None;
        }
        let mut transcript = Transcript::new();
        transcript.load(messages);
        Some(transcript)
    }
}
