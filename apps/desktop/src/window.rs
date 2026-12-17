use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, Focusable, PathPromptOptions, Render,
    SharedString, Subscription, Task, Window, actions, div, ease_out_quint, list, prelude::*, px,
};
use hermes_core::{
    BotRoster, GatewayConfig, ModelOptions, ProjectList, ProjectListStep, RoutineList,
    design::tokens,
    models::{
        ConnectionStatus, ProfileSessions, SessionEvent, SessionSearchHit, SessionSnapshot,
        SessionSummary, TopicName,
    },
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    approval::Choice,
    attachments,
    chat_open::HistoryView,
    clarify::Action as ClarifyAction,
    composer::{Composer, ComposerEvent},
    gateway::{self, Projects, Request, SessionEdit, Update},
    media_store::{MediaKey, RemoteFileAction, classify_remote, resolve_gateway_path},
    notifications, secure,
    settings::{self, Settings},
    slash, theme,
    transcript::{MediaContext, RowAction, TranscriptFile},
    workspace::{self, Workspace},
    workspace_scope,
};

mod alerts;
mod background;
mod bots;
mod chats;
mod complete;
mod compose;
mod groups;
mod kanban;
pub mod memory;
mod palette;
mod projects;
mod scroll_button;
mod share_picker;
mod sidebar;
mod skeleton;
mod switch_delay;
mod tab_order;
mod tabs;
pub(crate) mod toast;
mod toast_motion;
mod tools;
mod viewer;

#[cfg(test)]
mod live_tests;
#[cfg(feature = "snapshots")]
pub mod snapshot;

use bots::{BotForm, BotInputs};
use chats::{Chat, Key, Mark};
use groups::GroupsView;
use projects::ProjectForm;
pub use sidebar::Tab;
use tools::Inspector;

/// A delete waiting for the owner's yes.
enum Confirm {
    Chat {
        id: String,
        profile: String,
        title: String,
    },
    Project {
        profile: String,
        id: String,
        name: String,
    },
    Bot {
        name: String,
        title: String,
    },
    Routine {
        name: String,
        job: String,
        title: String,
    },
    Compress,
    Undo,
    Rewind(i64),
}

actions!(
    hermes,
    [
        StopReply,
        ShowSettings,
        ShowPalette,
        ClosePalette,
        NewChat,
        CloseTab,
        NextTab,
        PreviousTab,
        MoveTabLeft,
        MoveTabRight,
        ToggleSplit,
        FocusNext,
        FocusPrev,
        FocusPromptToast
    ]
);

pub struct Desktop {
    requests: UnboundedSender<Request>,
    settings: Entity<Settings>,
    settings_open: bool,
    workspace: Entity<Workspace>,
    workspace_open: bool,
    _workspace_subscription: Subscription,
    /// Reads each live chat's background work when due (`window/background.rs`).
    background_timer: background::BackgroundTimer,
    window_active: bool,
    reserved_preview_ports: Vec<u16>,
    p2p_forward_policies: HashMap<String, hermes_core::P2pForwardPolicy>,
    /// Composer Preview chips the owner closed, per chat; kept while the app runs, so a chat
    /// closed and opened again keeps them closed.
    dismissed_chips: crate::preview_model::DismissedChips,
    focus_before_palette: Option<gpui::FocusHandle>,
    palette: Entity<Composer>,
    palette_open: bool,
    palette_search: u64,
    palette_query: String,
    palette_status: String,
    palette_hits: Vec<SessionSearchHit>,
    /// What is typed in the palette, and the highlighted row.
    palette_typed: String,
    palette_index: usize,
    palette_scroll: gpui::ScrollHandle,
    completions: Vec<complete::Completion>,
    completion_index: usize,
    /// The composer text the completions are for.
    completion_for: String,
    completion_generation: u64,
    _palette_observer: Subscription,
    model_search: Entity<Composer>,
    topic_input: Entity<Composer>,
    /// The Telegram topic whose name is being typed.
    topic_rename: Option<sidebar::TopicTarget>,
    _field_subscriptions: [Subscription; 5],
    gateways: Vec<GatewayConfig>,
    gateways_loaded: bool,
    gateway: Option<String>,
    profiles: Vec<ProfileSessions>,
    tab: Tab,
    projects: HashMap<String, Result<Projects, String>>,
    /// Each project's own chat list, by `(profile, project id)`, as the core's list rules keep it:
    /// the Projects tab lists these chats, not only the ones the sidebar's rows hold.
    project_lists: HashMap<(String, String), ProjectList>,
    project_form: Option<ProjectForm>,
    project_name: Entity<Composer>,
    project_folder: Entity<Composer>,
    project_active: bool,
    /// The project whose actions show, as `profile/id`.
    project_menu: Option<String>,
    project_busy: bool,
    /// The open chat's Move bar is showing.
    moving: Option<crate::chat_view::MoveTarget>,
    move_search: Entity<Composer>,
    bots: Option<Result<BotRoster, String>>,
    bots_sheet_open: bool,
    bot_search: Entity<Composer>,
    bots_row_scroll: gpui::ScrollHandle,
    bots_drag: Option<crate::row_scroll::Drag>,
    bots_page: Option<(Instant, f32, f32)>,
    composer_pills_scroll: gpui::ScrollHandle,
    bot_form: Option<BotForm>,
    bot_inputs: BotInputs,
    /// The bot whose actions show, as its roster id.
    bot_menu: Option<String>,
    bot_chats: Option<(String, bool)>,
    bots_hidden_open: bool,
    bot_busy: bool,
    deleting_bot: Option<String>,
    /// A notice to show once the chat that is opening appears (opening clears notices).
    carry_notice: Option<String>,
    bot_models: Option<Result<ModelOptions, String>>,
    face_clock: crate::bot_mark::FaceClock,
    routines: HashMap<String, Result<RoutineList, String>>,
    /// The bot whose routines show.
    routines_open: Option<String>,
    /// Each bot's activity when its chat was last seen here, and the bots that moved since.
    bot_seen: HashMap<String, f64>,
    bot_unread: HashSet<String>,
    _bot_poll: Task<()>,
    groups: GroupsView,
    /// Per-(gateway, profile, room) group draft and recovery store living outside `GroupsView`
    /// and outside sidebar resets so drafts survive room/gateway switches, closes, and reconnects.
    group_drafts: crate::group_drafts::GroupDraftStore,
    kanban: crate::kanban_model::KanbanState,
    kanban_inputs: kanban::KanbanInputs,
    kanban_poll: Option<Task<()>>,
    kanban_needs_timer: Option<(u64, Task<()>)>,
    pending_kanban_tap: Option<(crate::kanban_model::PendingKanbanTap, Task<()>)>,
    kanban_focus: gpui::FocusHandle,
    toast_focus: gpui::FocusHandle,
    /// The top notice for prompts waiting in other chats: which notices, in what
    /// order (the core's board), the toast's motion, the chats they name, the colour of the one
    /// drawn, and a prompt to bring into view once its chat opens.
    notice_board: hermes_core::PromptNoticeBoard,
    notice_toast: toast::PromptToastState,
    notice_keys: HashMap<String, Key>,
    notice_look: hermes_core::design::PromptNoticeTone,
    notice_reveal: Option<(Key, String)>,
    _kanban_subscriptions: Vec<Subscription>,
    more_open: bool,
    model_open: bool,
    effort_open: bool,
    preview_overflow_open: bool,
    preview_chip_hovered: Option<String>,
    preview_pop_hovered: Option<String>,
    preview_chip_focuses: HashMap<String, gpui::FocusHandle>,
    todos_folded: bool,
    /// The queue card over the composer is open (it expands in place).
    queue_open: bool,
    /// Files dragged over the chat right now, by name: the drop overlay shows them.
    dropping: Option<Vec<String>>,
    /// The window's size, for the popovers' backdrops.
    viewport: gpui::Size<gpui::Pixels>,
    inspector: Inspector,
    _group_subscriptions: Vec<Subscription>,
    _group_poll: Task<()>,
    projects_requested: bool,
    /// The sidebar's gateway list is open.
    gateway_menu: bool,
    archived: Option<Result<Vec<SessionSummary>, String>>,
    topic_names: HashMap<String, Vec<TopicName>>,
    collapsed: HashSet<String>,
    /// Pins written here, held over sidebar reads that left before the write landed.
    pin_writes: HashMap<String, (bool, Instant)>,
    renaming: bool,
    rename_input: Entity<Composer>,
    editing: bool,
    confirm_delete: Option<Confirm>,
    /// The shown chat's session id and profile; `None` when the chat area is empty.
    session: Option<(String, String)>,
    /// The shown chat's state (blank when `session` is `None`).
    chat: Chat,
    /// Chats set aside: still followed, still receiving events.
    live: HashMap<Key, Chat>,
    /// Retained drafts and in-flight submissions kept across tab close until reopen or removal.
    detached_submits: crate::chat_submit::DetachedChatSubmitStore,
    /// The opened chats, across gateways, in tab order.
    tabs: Vec<Key>,
    split: Option<tabs::Split>,
    /// A chat to put beside the one on its way, once that one shows.
    pending_split: Option<Key>,
    /// A chat to show once its gateway is connected.
    pending_show: Option<(Key, String)>,
    /// A set-aside chat is standing in as `chat` while one of its updates is applied.
    background: bool,
    statuses: HashMap<String, ConnectionStatus>,
    /// The last chat lists of gateways not shown.
    sidebars: HashMap<String, Vec<ProfileSessions>>,
    syncing: HashSet<String>,
    opening_events: Option<Vec<(Key, SessionEvent)>>,
    /// The chat being read from the gateway, drawn in the shown one's place while `busy`.
    opening: Option<tabs::Opening>,
    /// A chat already on screen (cached messages or greeting), so history need not fade in.
    previewed: Option<String>,
    store: crate::store::Store,
    remembered: crate::store::State,
    /// A pending save of the window state (`remember_soon`).
    remembering: Option<Task<()>>,
    /// A pending deferred flush for throttled >4 KiB streaming Markdown tails.
    reparse_flush: Option<Task<()>>,
    /// Ticks the chat header's elapsed timer while a busy chat header is visible.
    header_status_tick: Option<Task<()>>,
    failure_tick: Option<(i64, Task<()>)>,
    hide_nous_models: bool,
    /// Settings ▸ Notifications' switches: what tells the owner a chat waits.
    notification_prefs: crate::settings_device::NotificationPrefs,
    /// Settings ▸ Bot relay, as remembered.
    bot_relay: bool,
    window_place: Option<crate::store::Window>,
    /// Delivered notifications and their chats.
    alerted: HashMap<String, Key>,
    /// Incremental per-session waiting counts and the Dock icon badge value.
    badge: crate::alert_counts::AlertBadge<Key>,
    _press_task: Task<()>,
    pair_link_slot: crate::p2p::pair_link_queue::WindowSlotId,
    _pair_link_task: Task<()>,
    share_slot: crate::share::ShareListenerId,
    _share_task: Task<()>,
    pending_share: Option<crate::share::PendingDesktopShare>,
    deferred_share_landing: Option<crate::share::PendingDesktopShare>,
    share_search: Entity<Composer>,
    _share_search_observer: Subscription,
    share_choose_bot_open: bool,
    share_page: crate::draft_store::SharePickerPage,
    draft_save: Option<Task<()>>,
    active_draft: Option<crate::draft_store::LocalDraft>,
    draft_store: crate::draft_store::DraftStore,
    draft_just_promoted: bool,
    picks: std::collections::BTreeMap<String, crate::store::Pick>,
    _memory_subscription: Subscription,
    _trusted_subscription: Subscription,
    commands: Vec<(String, String)>,
    composer: Entity<Composer>,
    notice: String,
    /// The picture shown over the window.
    viewer: Option<viewer::Viewer>,
    connected: bool,
    busy: bool,
    _updates: Task<()>,
    _composer: Subscription,
    _composer_observer: Subscription,
    _settings_subscription: Subscription,
    _rename_subscription: Subscription,
    _project_subscriptions: [Subscription; 2],
    _bot_subscriptions: Vec<Subscription>,
}

impl Desktop {
    pub fn new(directory: PathBuf, window: Option<&Window>, cx: &mut Context<Self>) -> Self {
        let store = crate::store::Store::new(&directory);
        let drafts_path = directory.join("local-drafts-v1.json");
        let state = store.state();
        cx.set_global(crate::links::TrustedSites(state.trusted_sites.clone()));
        // Trusting or forgetting a site is saved at once.
        let trusted_subscription =
            cx.observe_global::<crate::links::TrustedSites>(|this, cx| this.remember(cx));
        let (requests, mut updates) = gateway::start(directory);
        // Every redraw (each streamed token, each scroll tick) passes here: `refresh_alerts` reads
        // incremental per-session counters in O(1), and saving window state is debounced.
        let memory_subscription = cx.observe_self(|this, cx| {
            this.remember_soon(cx);
            this.refresh_alerts();
        });
        cx.on_app_quit(|this, cx| {
            this.leave_active_draft(cx);
            this.workspace
                .update(cx, |panel, cx| panel.teardown_all_previews(cx));
            this.remembering = None;
            let flushed = this.flush_open_group_draft_on_quit(cx);
            this.remember(cx);
            async move {
                if let Some(done) = flushed {
                    let _ = done.await;
                }
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            this.workspace
                .update(cx, |panel, cx| panel.teardown_all_previews(cx));
            crate::p2p::pair_link_queue::unregister_window(this.pair_link_slot);
            crate::share::unregister_share_listener(this.share_slot);
            this.remembering = None;
            this.remember(cx);
        })
        .detach();
        let mut presses = notifications::presses();
        let press_task = cx.spawn(async move |this, cx| {
            while let Some(target) = presses.recv().await {
                if this
                    .update(cx, |this, cx| {
                        cx.activate(true);
                        this.open_notification_target(target, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let (pair_link_slot, mut pair_links) = crate::p2p::pair_link_queue::register_window();
        let pair_link_task = cx.spawn(async move |this, cx| {
            while let Some(incoming) = pair_links.recv().await {
                if this
                    .update(cx, |this, cx| {
                        cx.activate(true);
                        this.open_incoming_pair_link(incoming, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let (share_slot, mut incoming_shares) = crate::share::register_share_listener();
        let share_task = cx.spawn(async move |this, cx| {
            while let Some(share) = incoming_shares.recv().await {
                if this
                    .update(cx, |this, cx| {
                        cx.activate(true);
                        this.present_share(share, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let share_search = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Search chats and bots");
            input
        });
        let share_search_observer = cx.observe(&share_search, |_, _, cx| cx.notify());
        let device = settings::DeviceSettings {
            hide_nous_models: state.hide_nous_models,
            notifications: state.notifications,
            bot_relay: state.bot_relay,
            cache_dir: store.cache_dir(),
        };
        let settings = cx.new(|cx| Settings::new(requests.clone(), device, cx));
        // The core's relay takes each gateway as it connects, so the remembered choice applies
        // from the start (iOS `applyStoredBotRelay`).
        if state.bot_relay {
            let _ = requests.send(Request::SetBotRelay(true));
        }
        let settings_subscription = cx.subscribe(&settings, |this, _, event, cx| match event {
            settings::Event::Close => {
                this.settings_open = false;
                this.sync_workspace(cx);
                this.on_kanban_became_active(cx);
                cx.notify();
            }
            settings::Event::Connect(id) if this.can_switch() => {
                this.settings_open = false;
                // Asked for from the registry: reconnect with its saved settings.
                this.connect_gateway(id.clone(), true, cx);
            }
            settings::Event::Connect(_) => {}
            settings::Event::HideNousModels(hide) => {
                this.hide_nous_models = *hide;
                cx.notify();
            }
            settings::Event::Notifications(prefs) => {
                this.apply_notification_prefs(*prefs);
                cx.notify();
            }
            settings::Event::BotRelay(enabled) => {
                this.bot_relay = *enabled;
                cx.notify();
            }
        });
        let workspace = cx.new(|cx| Workspace::new(requests.clone(), window, cx));
        let workspace_subscription =
            cx.subscribe(&workspace, |this, _, event: &workspace::WorkspaceEvent, cx| {
                match event {
                    workspace::WorkspaceEvent::ClosePane => {
                        this.workspace_open = false;
                        this.sync_workspace(cx);
                        cx.notify();
                    }
                    workspace::WorkspaceEvent::Background { chat, ask } => {
                        this.background_ask(chat.clone(), ask, cx);
                    }
                    workspace::WorkspaceEvent::PreviewActivated => {
                        this.sync_workspace(cx);
                        cx.notify();
                    }
                }
            });
        let palette = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Search chats, gateways and commands…");
            input.bare = true;
            input.allow_empty_submit = true;
            input
        });
        let model_search = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Search models…");
            input.bare = true;
            input.allow_empty_submit = true;
            input
        });
        let topic_input = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Topic name");
            input.bare = true;
            // An empty name clears the one saved.
            input.allow_empty_submit = true;
            input
        });
        let bot_search = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Search bots…");
            input.bare = true;
            input.submit_enabled = false;
            input
        });
        let move_search = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Search projects");
            input.bare = true;
            input.submit_enabled = false;
            input
        });
        let field_subscriptions = [
            cx.observe(&move_search, |_, _, cx| cx.notify()),
            cx.observe(&model_search, |_, _, cx| cx.notify()),
            cx.observe(&bot_search, |_, _, cx| cx.notify()),
            cx.subscribe(&model_search, |this, _, ComposerEvent::Submit(_), cx| {
                this.take_first_model(cx)
            }),
            cx.subscribe(&topic_input, |this, _, ComposerEvent::Submit(text), cx| {
                this.finish_topic_rename(text.clone(), cx)
            }),
        ];
        let rename_input = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Chat title");
            input
        });
        let rename_subscription = cx
            .subscribe(&rename_input, |this, _, ComposerEvent::Submit(text), cx| {
                this.finish_rename(text.clone(), cx)
            });
        let project_name = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Project name");
            input
        });
        let project_folder = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Folder on the gateway host, e.g. /home/me/code/app");
            input
        });
        // Enter clears an input before its Submit arrives: put the text back, then save.
        let project_subscriptions = [
            cx.subscribe(
                &project_name,
                |this, input, ComposerEvent::Submit(text), cx| {
                    input.update(cx, |input, cx| input.restore_draft(text.clone(), cx));
                    this.submit_project_form(cx)
                },
            ),
            cx.subscribe(
                &project_folder,
                |this, input, ComposerEvent::Submit(text), cx| {
                    input.update(cx, |input, cx| input.restore_draft(text.clone(), cx));
                    this.submit_project_form(cx)
                },
            ),
        ];
        let (bot_inputs, bot_subscriptions) = BotInputs::new(cx);
        let (kanban_inputs, kanban_subscriptions) = kanban::KanbanInputs::new(cx);
        let (groups, group_subscriptions) = GroupsView::new(cx);
        let group_poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if this.update(cx, |this, cx| this.poll_groups(cx)).is_err() {
                    break;
                }
            }
        });
        // The roster and open routines are re-read every 20 s, as the Swift app and desktop do.
        let bot_poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(20))
                    .await;
                if this.update(cx, |this, cx| this.poll_bots(cx)).is_err() {
                    break;
                }
            }
        });
        let composer = cx.new(|cx| {
            let mut composer = Composer::new(cx);
            composer.bare = true;
            composer.submit_enabled = false;
            composer.set_placeholder("Message Hermes");
            composer
        });
        let subscription = cx.subscribe(&composer, |this, _, ComposerEvent::Submit(text), cx| {
            this.submit(text.clone(), cx);
        });
        let observer = cx.observe(&composer, |this, _, cx| {
            if this.active_draft.as_ref().is_some_and(|d| {
                !d.is_sending() && d.text != this.composer.read(cx).content
            }) {
                this.draft_save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let _ = this.update(cx, |this, cx| this.save_active_draft(cx));
                }));
            }
            this.clear_share_landed_notice_if_empty(cx);
            this.refresh_completions(cx);
            cx.notify();
        });
        let palette_observer = cx.observe(&palette, |this, _, cx| this.palette_changed(cx));
        let task = if let Some(window) = window {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(update) = updates.recv().await {
                    let keep = cx
                        .update(|window, cx| {
                            this.update(cx, |this, cx| {
                                this.receive(update, Some(window), cx);
                                this.settle_background(false, cx);
                            })
                            .is_ok()
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            })
        } else {
            cx.spawn(async move |this, cx| {
                while let Some(update) = updates.recv().await {
                    if this
                        .update(cx, |this, cx| {
                            this.receive(update, None, cx);
                            this.settle_background(false, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
        };
        let mut desktop = Self {
            requests,
            settings,
            settings_open: false,
            workspace,
            workspace_open: false,
            _workspace_subscription: workspace_subscription,
            background_timer: Default::default(),
            window_active: window.map_or(true, |w| w.is_window_active()),
            reserved_preview_ports: Vec::new(),
            p2p_forward_policies: HashMap::new(),
            dismissed_chips: Default::default(),
            focus_before_palette: None,
            palette,
            palette_open: false,
            palette_search: 0,
            palette_query: String::new(),
            palette_status: String::new(),
            palette_hits: Vec::new(),
            palette_typed: String::new(),
            palette_index: 0,
            palette_scroll: gpui::ScrollHandle::new(),
            completions: Vec::new(),
            completion_index: 0,
            completion_for: String::new(),
            completion_generation: 0,
            _palette_observer: palette_observer,
            model_search,
            topic_input,
            topic_rename: None,
            _field_subscriptions: field_subscriptions,
            gateways: Vec::new(),
            gateways_loaded: false,
            gateway: None,
            profiles: Vec::new(),
            tab: Tab::Chats,
            projects: HashMap::new(),
            project_lists: HashMap::new(),
            project_form: None,
            project_name,
            project_folder,
            project_active: true,
            project_menu: None,
            project_busy: false,
            moving: None,
            move_search,
            bots: None,
            bots_sheet_open: false,
            bot_search,
            bots_row_scroll: gpui::ScrollHandle::new(),
            bots_drag: None,
            bots_page: None,
            composer_pills_scroll: gpui::ScrollHandle::new(),
            bot_form: None,
            bot_inputs,
            bot_menu: None,
            bot_chats: None,
            bots_hidden_open: false,
            bot_busy: false,
            deleting_bot: None,
            carry_notice: None,
            bot_models: None,
            face_clock: Default::default(),
            routines: HashMap::new(),
            routines_open: None,
            bot_seen: HashMap::new(),
            bot_unread: HashSet::new(),
            _bot_poll: bot_poll,
            groups,
            group_drafts: Default::default(),
            kanban: Default::default(),
            kanban_inputs,
            kanban_poll: None,
            kanban_needs_timer: None,
            pending_kanban_tap: None,
            kanban_focus: cx.focus_handle(),
            toast_focus: cx.focus_handle(),
            notice_board: Default::default(),
            notice_toast: Default::default(),
            notice_keys: HashMap::new(),
            notice_look: hermes_core::design::PromptNoticeTone::Warning,
            notice_reveal: None,
            _kanban_subscriptions: kanban_subscriptions,
            more_open: false,
            model_open: false,
            effort_open: false,
            preview_overflow_open: false,
            preview_chip_hovered: None,
            preview_pop_hovered: None,
            preview_chip_focuses: HashMap::new(),
            todos_folded: true,
            queue_open: false,
            dropping: None,
            viewport: Default::default(),
            inspector: Inspector::default(),
            _group_subscriptions: group_subscriptions,
            _group_poll: group_poll,
            projects_requested: false,
            gateway_menu: false,
            archived: None,
            topic_names: HashMap::new(),
            collapsed: HashSet::new(),
            pin_writes: HashMap::new(),
            renaming: false,
            rename_input,
            editing: false,
            confirm_delete: None,
            session: None,
            chat: Chat::default(),
            live: HashMap::new(),
            detached_submits: Default::default(),
            tabs: Vec::new(),
            split: None,
            pending_show: None,
            pending_split: None,
            background: false,
            statuses: HashMap::new(),
            sidebars: HashMap::new(),
            syncing: HashSet::new(),
            opening_events: None,
            opening: None,
            previewed: None,
            store,
            remembered: Default::default(),
            remembering: None,
            reparse_flush: None,
            header_status_tick: None,
            failure_tick: None,
            hide_nous_models: state.hide_nous_models,
            notification_prefs: state.notifications,
            bot_relay: state.bot_relay,
            window_place: None,
            alerted: HashMap::new(),
            badge: crate::alert_counts::AlertBadge::new(),
            _press_task: press_task,
            pair_link_slot,
            _pair_link_task: pair_link_task,
            share_slot,
            _share_task: share_task,
            pending_share: None,
            deferred_share_landing: None,
            share_search,
            _share_search_observer: share_search_observer,
            share_choose_bot_open: false,
            share_page: crate::draft_store::SharePickerPage::Root,
            draft_save: None,
            active_draft: None,
            draft_store: crate::draft_store::DraftStore::load(
                Some(drafts_path),
                crate::draft_store::now_secs(),
            ),
            draft_just_promoted: false,
            picks: Default::default(),
            _memory_subscription: memory_subscription,
            _trusted_subscription: trusted_subscription,
            commands: slash::help(&[]),
            composer,
            notice: "Loading saved gateways…".into(),
            viewer: None,
            connected: false,
            busy: false,
            _updates: task,
            _composer: subscription,
            _composer_observer: observer,
            _settings_subscription: settings_subscription,
            _rename_subscription: rename_subscription,
            _project_subscriptions: project_subscriptions,
            _bot_subscriptions: bot_subscriptions,
        };
        desktop.recall(state);
        desktop
    }

    fn toggle_workspace(&mut self, cx: &mut Context<Self>) {
        self.workspace_open = !self.workspace_open;
        if self.workspace_open {
            self.inspector.open = false;
            // Files and Changes follow the chat's project, so the rail reads the project trees.
            let gateway_id = self.chat.gateway.clone();
            self.ensure_projects_loaded_for_preview(&gateway_id, cx);
        }
        self.sync_workspace(cx);
        cx.notify();
    }

    fn workspace_pane_visible(&self) -> bool {
        self.workspace_open
            && !self.settings_open
            && self.groups.open.is_none()
            && !self.kanban.open
    }

    fn preview_context_for_chat(&self, chat: &Chat) -> Option<workspace::PreviewContext> {
        let gateway = self
            .gateways
            .iter()
            .find(|g| g.id == chat.gateway)
            .cloned()?;
        let is_active_gateway = self.gateway.as_deref() == Some(chat.gateway.as_str());
        let profile_homes: Vec<String> = if is_active_gateway {
            self.profiles
                .iter()
                .filter_map(|group| group.profile.path.clone())
                .collect()
        } else {
            Vec::new()
        };
        let project_folders = if is_active_gateway
            && let Some(Ok(projects)) = self.projects.get(&chat.profile)
        {
            crate::preview_model::select_project_folders(
                self.gateway.as_deref(),
                &chat.gateway,
                &projects.tree.projects,
                &projects.stored,
                &chat.id,
                chat.cwd.as_deref(),
                &profile_homes,
            )
        } else {
            Vec::new()
        };
        let connected = !gateway.paused
            && (matches!(
                self.statuses.get(&chat.gateway),
                Some(ConnectionStatus::Connected)
            ) || (is_active_gateway && self.connected));
        Some(workspace::PreviewContext {
            gateway,
            session: chat.id.clone(),
            profile: chat.profile.clone(),
            cwd: chat.cwd.clone(),
            project_folders,
            profile_homes,
            all_gateways: self.gateways.clone(),
            discovered_ports: self.reserved_preview_ports.clone(),
            connected,
        })
    }

    fn ensure_projects_loaded_for_preview(&mut self, chat_gateway: &str, cx: &mut Context<Self>) {
        if !self.projects_requested
            && self.connected
            && !self.is_gateway_paused(chat_gateway)
            && self.gateway.as_deref() == Some(chat_gateway)
        {
            self.request_projects(cx);
        }
    }

    fn sync_workspace(&mut self, cx: &mut Context<Self>) {
        if self.background {
            return;
        }
        // The rail follows the chat; its root (Files and Changes) is chosen by the panel from the
        // chat's stored project, never the chat's cwd.
        let target = if self.workspace_open {
            match (&self.gateway, &self.session) {
                (Some(gateway), Some((session, profile))) if !self.is_gateway_paused(gateway) => {
                    Some(workspace::Target {
                        gateway: gateway.clone(),
                        session: session.clone(),
                        profile: profile.clone(),
                        root: None,
                    })
                }
                _ => None,
            }
        } else {
            None
        };
        // Files and Changes show a stored project's folders: a chat outside one (or before the
        // trees arrive) shows Processes and Preview only.
        let project = self.session.as_ref().and_then(|(session, profile)| {
            let Some(Ok(projects)) = self.projects.get(profile) else {
                return None;
            };
            let ids: Vec<&str> = std::iter::once(session.as_str())
                .chain(self.chat.stored_id.as_deref())
                .collect();
            workspace_scope::project_scope(&ids, &projects.tree, &projects.stored)
        });
        let cwd = self.chat.cwd.clone();
        let preview_ctx = self
            .session
            .as_ref()
            .and_then(|_| self.preview_context_for_chat(&self.chat));
        let pane_visible = self.workspace_pane_visible();
        if pane_visible && self.workspace.read(cx).is_preview_active() {
            let gateway_id = self.chat.gateway.clone();
            self.ensure_projects_loaded_for_preview(&gateway_id, cx);
        }
        let window_active = self.window_active;
        self.workspace.update(cx, |panel, cx| {
            panel.sync(
                target,
                project,
                cwd.as_deref(),
                preview_ctx,
                pane_visible,
                window_active,
                cx,
            )
        });
        self.push_background_panel(cx);
    }

    /// Opens `raw` in the right-rail Preview pane for the currently shown chat (D7).
    pub(crate) fn open_preview(
        &mut self,
        raw: &str,
        label: Option<&str>,
        provenance: crate::preview_model::PreviewProvenance,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() || self.groups.open.is_some() || self.kanban.open {
            return;
        }
        let Some(ctx) = self.preview_context_for_chat(&self.chat) else {
            self.notice = "Connect to a gateway before opening Preview.".into();
            cx.notify();
            return;
        };
        let gateway_id = ctx.gateway.id.clone();
        let key = ctx.key();
        self.ensure_projects_loaded_for_preview(&gateway_id, cx);
        self.inspector.open = false;
        self.workspace_open = true;
        self.workspace.update(cx, |panel, cx| {
            panel.open_preview_for_chat(key, raw, label, provenance, ctx, true, cx);
        });
        self.sync_workspace(cx);
        cx.notify();
    }

    /// The shown chat, as its composer chips are dismissed for.
    fn chip_chat(&self) -> crate::preview_model::ChipChat {
        (
            self.chat.gateway.clone(),
            self.chat.profile.clone(),
            self.chat.id.clone(),
        )
    }

    /// The composer row's chips for the shown chat (`preview_model::shown_preview_chips`).
    pub(super) fn shown_preview_chips(&self) -> Vec<crate::preview_model::ShownChip> {
        crate::preview_model::shown_preview_chips(
            &self.chat.preview_artifacts,
            &self.chip_chat(),
            &self.dismissed_chips,
            self.gateways.iter().find(|g| g.id == self.chat.gateway),
            &self.gateways,
            &self.reserved_preview_ports,
        )
    }

    /// A composer chip's click: closes its Preview tab when that is the one shown, else opens it
    /// (Hermes Desktop's `togglePreview`).
    pub(super) fn toggle_preview_chip(
        &mut self,
        target: &str,
        label: &str,
        provenance: crate::preview_model::PreviewProvenance,
        cx: &mut Context<Self>,
    ) {
        let key = self.chat.key();
        let shown = if self.workspace_pane_visible() {
            self.workspace
                .read(cx)
                .preview_tab_showing(&key, target, provenance, cx)
        } else {
            None
        };
        match shown {
            Some(tab) => {
                self.workspace
                    .update(cx, |panel, cx| panel.close_preview_tab(tab, cx));
                cx.notify();
            }
            None => self.open_preview(target, Some(label), provenance, cx),
        }
    }

    /// Hides a composer chip in the shown chat for as long as the app runs.
    pub(super) fn dismiss_preview_chip(&mut self, id: &str, cx: &mut Context<Self>) {
        let chat = self.chip_chat();
        self.dismissed_chips.dismiss(&chat, id);
        if self.preview_chip_hovered.as_deref() == Some(id) {
            self.preview_chip_hovered = None;
        }
        if self.preview_pop_hovered.as_deref() == Some(id) {
            self.preview_pop_hovered = None;
        }
        cx.notify();
    }

    /// Hides all currently shown preview chips in the shown chat and closes the overflow list.
    pub(super) fn dismiss_all_preview_chips(&mut self, cx: &mut Context<Self>) {
        let chat = self.chip_chat();
        let ids: Vec<String> = self
            .shown_preview_chips()
            .into_iter()
            .map(|shown| shown.chip.id)
            .collect();
        self.dismissed_chips.dismiss_all(&chat, ids);
        self.preview_overflow_open = false;
        self.preview_chip_hovered = None;
        self.preview_pop_hovered = None;
        cx.notify();
    }

    /// Routes a Markdown link click/menu action from a specific transcript `scope` so clicks in
    /// the side-by-side split chat open Preview for THAT chat, and links in Group views never
    /// open Preview behind the Group view.
    pub(crate) fn open_preview_from_scope(
        &mut self,
        scope: &str,
        raw: &str,
        label: Option<&str>,
        provenance: crate::preview_model::PreviewProvenance,
        cx: &mut Context<Self>,
    ) {
        if self.groups.open.is_some() || self.kanban.open {
            return;
        }
        if let Some(token) = scope.strip_prefix("markdown-preview-") {
            let Some(document) = self.workspace.read(cx).markdown_document(token, cx) else { return };
            if provenance == crate::preview_model::PreviewProvenance::File {
                if let Some(path) = hermes_core::resolve_markdown_file_link(document, raw.into()) {
                    self.open_preview(&path, label, provenance, cx);
                }
            } else {
                self.open_preview(raw, label, provenance, cx);
            }
            return;
        }
        if !scope.starts_with("chat-") {
            return;
        }
        if self.session.is_some() && self.chat.transcript.scope().as_ref() == scope {
            self.open_preview(raw, label, provenance, cx);
            return;
        }
        let target = self
            .live
            .iter()
            .find(|(_, chat)| chat.transcript.scope().as_ref() == scope)
            .map(|(key, chat)| (key.clone(), chat.profile.clone()));
        let Some((key, profile)) = target else {
            return;
        };
        self.focus_chat(key.clone(), profile, cx);
        if self.shows(&key) {
            self.open_preview(raw, label, provenance, cx);
        } else if let Some(ctx) = self
            .chat_for(&key)
            .and_then(|chat| self.preview_context_for_chat(chat))
        {
            self.workspace.update(cx, |panel, cx| {
                panel.open_preview_for_chat(key, raw, label, provenance, ctx, false, cx);
            });
        }
    }

    pub(super) fn hide_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            self.settings
                .update(cx, |settings, cx| settings.clear_confirm(cx));
            self.sync_workspace(cx);
            self.on_kanban_became_active(cx);
        }
    }

    fn show_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open && self.settings.read(cx).has_confirm_prompt() {
            return;
        }
        self.focus_before_palette = window.focused(cx);
        self.hide_settings(cx);
        self.kanban.close_menus();
        self.palette_open = true;
        self.palette_typed.clear();
        self.palette_index = 0;
        self.palette_hits.clear();
        self.palette_query.clear();
        self.palette_status.clear();
        self.palette
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        let focus = self.palette.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// True while any modal, sheet, palette, popover, confirmation, or context menu sits above
    /// the chat column (used to prevent toast shortcuts from focusing or answering behind it).
    pub(super) fn has_modal_overlay(&self, cx: &gpui::App) -> bool {
        self.settings_open
            || self.palette_open
            || self.pending_share.is_some()
            || self.viewer.is_some()
            || self.bots_sheet_open
            || self.moving.is_some()
            || self.confirm_delete.is_some()
            || self.project_form.is_some()
            || self.bot_form.is_some()
            || self.renaming
            || self.topic_rename.is_some()
            || self.kanban.open
            || self.groups.open.is_some()
            || self.more_open
            || self.model_open
            || self.effort_open
            || self.preview_overflow_open
            || self.project_menu.is_some()
            || self.gateway_menu
            || self.opening().is_some()
            || theme::has_open_menu(cx)
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_share.is_some() {
            self.dismiss_share(cx);
            return;
        }
        if theme::close_menu(window, cx) {
            return;
        }
        if self.viewer.take().is_some() {
            cx.notify();
            return;
        }
        if self.palette_open {
            self.palette_open = false;
            self.palette_search = self.palette_search.wrapping_add(1);
            if let Some(previous) = self.focus_before_palette.take() {
                window.focus(&previous, cx);
            } else if self.kanban.open {
                window.focus(&self.kanban_focus, cx);
            } else if self.session.is_some() {
                window.focus(&self.composer.read(cx).focus_handle(cx), cx);
            }
            cx.notify();
            return;
        }
        if self.project_menu.take().is_some() {
            cx.notify();
            return;
        }
        if self.gateway_menu {
            self.gateway_menu = false;
            cx.notify();
            return;
        }
        if self.more_open || self.model_open || self.effort_open || self.preview_overflow_open {
            self.more_open = false;
            self.model_open = false;
            self.effort_open = false;
            self.preview_overflow_open = false;
            cx.notify();
            return;
        }
        if self.kanban.open && self.dismiss_kanban_overlay(window, cx) {
            return;
        }
        if self.kanban.open && self.kanban.task.is_some() {
            self.close_kanban_task(window, cx);
            return;
        }
        if self.bots_sheet_open {
            if let Some(form) = &mut self.bot_form {
                if form.models_open || form.tools_open || form.instructions_open {
                    form.models_open = false;
                    form.tools_open = false;
                    form.instructions_open = false;
                } else {
                    self.bot_form = None;
                }
            } else {
                self.close_all_bots(cx);
            }
            cx.notify();
            return;
        }
        if self.renaming
            || self.confirm_delete.is_some()
            || self.project_form.is_some()
            || self.bot_form.is_some()
            || self.moving.is_some()
            || self.topic_rename.is_some()
        {
            self.topic_rename = None;
            self.renaming = false;
            self.confirm_delete = None;
            self.project_form = None;
            self.bot_form = None;
            self.moving = None;
            if self.session.is_some() {
                window.focus(&self.composer.read(cx).focus_handle(cx), cx);
            }
            cx.notify();
            return;
        }
        if !self.has_modal_overlay(cx)
            && !self.notice_toast.is_minimised()
            && self.toast_focus.contains_focused(window, cx)
        {
            self.minimise_prompt_toast(window, cx);
        }
    }

    fn search_chats(&mut self, query: String, cx: &mut Context<Self>) {
        if !self.palette_open {
            return;
        }
        let Some(gateway) = self.gateway.clone().filter(|_| self.connected) else {
            self.palette_status = "Connect a gateway to search chats.".into();
            cx.notify();
            return;
        };
        let id = self.palette_search.wrapping_add(1);
        let profiles = self
            .profiles
            .iter()
            .map(|group| group.profile.name.clone())
            .collect();
        if self.send(
            Request::Search {
                id,
                gateway,
                profiles,
                query: query.clone(),
            },
            cx,
        ) {
            self.palette_search = id;
            self.palette_query = query;
            self.palette_status = "Searching…".into();
            self.palette_hits.clear();
            cx.notify();
        }
    }

    pub fn window_activation_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let was_active = self.window_active;
        self.window_active = window.is_window_active();
        if self.window_active {
            crate::p2p::pair_link_queue::mark_window_active(self.pair_link_slot);
        }
        let pane_visible = self.workspace_pane_visible();
        let window_active = self.window_active;
        self.workspace.update(cx, |panel, cx| {
            panel.set_visibility(pane_visible, window_active, cx)
        });
        if !window_active {
            self.bots_drag = None;
        }
        self.on_kanban_activation_changed(was_active, cx);
        cx.notify();
    }

    /// Routes an OS `hermes-p2p://pair?code=...` link into Settings → Gateways → Add Gateway
    /// (P2P confirmation flow). Never auto-redeems and never logs the link.
    fn open_incoming_pair_link(
        &mut self,
        incoming: crate::p2p::pair_link_queue::IncomingPairLink,
        cx: &mut Context<Self>,
    ) {
        self.viewer = None;
        self.more_open = false;
        self.model_open = false;
        self.effort_open = false;
        self.preview_overflow_open = false;
        self.palette_open = false;
        if !self.settings_open {
            self.settings_open = true;
            self.cancel_kanban_poll();
            self.sync_workspace(cx);
            self.sync_settings(cx);
            self.settings.update(cx, |settings, cx| settings.opened(cx));
        }
        self.settings.update(cx, |settings, cx| {
            settings.handle_incoming_pair_link(incoming, cx);
        });
        cx.notify();
    }

    fn open_gateway_editor(&mut self, id: String, cx: &mut Context<Self>) {
        self.show_settings(cx);
        self.settings.update(cx, |s, cx| s.open_edit_gateway(&id, cx));
        cx.notify();
    }

    fn show_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            return;
        }
        self.settings_open = true;
        self.palette_open = false;
        self.cancel_kanban_poll();
        self.sync_workspace(cx);
        self.sync_settings(cx);
        self.settings.update(cx, |settings, cx| settings.opened(cx));
        cx.notify();
    }

    fn sync_settings(&mut self, cx: &mut Context<Self>) {
        if self.background {
            return;
        }
        let gateways = self.gateways.clone();
        let shown = self.gateway.clone();
        let connected = self.connected.then(|| self.gateway.clone()).flatten();
        let profiles = self
            .profiles
            .iter()
            .map(|group| group.profile.name.clone())
            .collect();
        let preferred = self.session.as_ref().map(|(_, profile)| profile.clone());
        let gateways_loaded = self.gateways_loaded;
        self.settings.update(cx, |settings, cx| {
            settings.sync(gateways, gateways_loaded, shown, connected, profiles, preferred, cx)
        });
    }

    fn update_composer(&self, cx: &mut Context<Self>) {
        if self.background {
            return;
        }
        let draft_sending = self.active_draft.as_ref().is_some_and(|d| d.is_sending());
        let has_target = self.session.is_some() || self.active_draft.is_some();
        // Sending waits for the gateway's history (§3o.B), and for what was picked meanwhile
        // (§3o.C).
        let enabled = self.connected
            && has_target
            && !draft_sending
            && self.can_switch()
            && self.history_view().send_ready()
            && hermes_core::design::held_picks_is_empty(self.chat.held.clone());
        // The composer lent to a chat on its way is not the shown chat's turn's.
        let (sending, streaming, files) = (
            self.chat.submit.sending || draft_sending,
            self.chat.streaming && !self.composer_lent(),
            !self.chat.attachments.is_empty(),
        );
        self.composer.update(cx, |input, cx| {
            input.set_read_only(draft_sending, cx);
            input.submit_enabled = enabled && !sending;
            input.allow_empty_submit = files;
            input.set_placeholder(if self.current_gateway_paused() {
                "Gateway paused"
            } else if !self.connected {
                "Not connected"
            } else if streaming {
                "Steer or queue a follow-up…"
            } else {
                "Message Hermes"
            });
        });
        cx.notify();
    }

    pub(super) fn open_draft(
        &mut self,
        profile: Option<String>,
        project_id: Option<String>,
        project_label: Option<String>,
        cwd: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.leave_failed_open(cx);
        self.leave_active_draft(cx);
        let Some(gateway) = self.gateway.clone().or_else(|| {
            self.gateways
                .iter()
                .find(|g| g.is_active)
                .or_else(|| self.gateways.first())
                .map(|g| g.id.clone())
        }) else {
            return;
        };
        let draft_id = crate::draft_store::next_draft_id();
        let draft = crate::draft_store::LocalDraft::new(
            draft_id,
            gateway.clone(),
            profile,
            project_id,
            project_label,
            cwd,
        );
        self.park(cx);
        self.session = None;
        self.chat = Chat::default();
        self.chat.gateway = gateway;
        self.chat.id = draft.id.clone();
        self.chat.profile = draft.profile.clone();
        self.chat.cwd = draft.cwd.clone();
        self.chat.title = hermes_core::design::draft_default_title();
        self.chat.attachments.clear();
        self.chat.share_landed_notice = false;
        self.composer
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        self.active_draft = Some(draft);
        self.draft_just_promoted = false;
        self.notice.clear();
        self.update_composer(cx);
        cx.notify();
    }

    fn save_active_draft(&mut self, cx: &Context<Self>) {
        if let Some(draft) = self.active_draft.as_mut()
            && !draft.is_sending()
        {
            draft.text = self.composer.read(cx).content.clone();
            draft.set_attachments(&self.chat.attachments);
            self.draft_store.save_or_vanish(draft, crate::draft_store::now_secs());
        }
    }

    pub(super) fn leave_active_draft(&mut self, cx: &Context<Self>) {
        self.draft_save = None;
        self.save_active_draft(cx);
        self.active_draft = None;
    }

    // The store owns in-flight sends even when another draft or chat is visible.
    fn update_draft_send(&mut self, id: &str, change: impl FnOnce(&mut crate::draft_store::LocalDraft)) -> bool {
        let Some(updated) = self.draft_store.update_send(id, change) else { return false };
        if self.active_draft.as_ref().is_some_and(|d| d.id == id) {
            self.active_draft = Some(updated);
            return true;
        }
        false
    }

    pub(super) fn reopen_draft(&mut self, draft_id: &str, cx: &mut Context<Self>) {
        self.leave_active_draft(cx);
        let Some(draft) = self.draft_store.get(draft_id).cloned() else {
            return;
        };
        self.park(cx);
        self.session = None;
        self.chat = Chat::default();
        self.chat.gateway = draft.gateway.clone();
        self.chat.id = draft.id.clone();
        self.chat.profile = draft.profile.clone();
        self.chat.cwd = draft.cwd.clone();
        self.chat.model = draft.model.clone();
        self.chat.provider = draft.provider.clone();
        self.chat.effort = draft.reasoning.clone();
        self.chat.fast = draft.fast.unwrap_or(false);
        self.chat.title = hermes_core::design::draft_default_title();
        self.chat.attachments = draft.attachments.clone();
        let text = draft.text.clone();
        self.composer
            .update(cx, |input, cx| input.restore_draft(text, cx));
        self.active_draft = Some(draft);
        self.draft_just_promoted = false;
        self.notice.clear();
        self.update_composer(cx);
        cx.notify();
    }

    pub(super) fn discard_draft(&mut self, draft_id: &str, cx: &mut Context<Self>) {
        if self.active_draft.as_ref().is_some_and(|d| d.id == draft_id) {
            self.active_draft = None;
            self.chat.attachments.clear();
            self.composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        }
        self.draft_store.remove(draft_id);
        cx.notify();
    }

    fn push_user(&mut self, text: String, attachments: &[PathBuf]) -> usize {
        let row = self.chat.transcript.push_user(text, attachments);
        if row == 0 {
            // Let the first message arrive without fading the whole history over it.
            self.previewed = Some(self.chat.id.clone());
        }
        row
    }

    fn submit(&mut self, text: String, cx: &mut Context<Self>) {
        self.chat.share_landed_notice = false;
        if let Some(draft) = self.active_draft.as_mut() {
            if draft.is_sending() {
                return;
            }
            let trimmed = text.trim().to_owned();
            let files = self.chat.attachments.clone();
            if !hermes_core::design::draft_can_send(
                draft.phase.clone(),
                trimmed.clone(),
                files.len() as u32,
                self.connected,
            ) {
                // Keep text in composer when offline or empty (never auto-send on reconnect).
                self.composer
                    .update(cx, |input, cx| input.restore_draft(text, cx));
                if !self.connected {
                    self.notice = hermes_core::design::draft_offline_notice();
                }
                cx.notify();
                return;
            }
            // Variant B: keep text in composer (dimmed/read-only) until gateway accepts the prompt.
            self.composer
                .update(cx, |input, cx| input.restore_draft(text.clone(), cx));
            draft.text = text;
            draft.set_attachments(&files);
            let Some(plan) = draft.retry_plan() else {
                return;
            };
            let is_retry = matches!(draft.phase, hermes_core::design::DraftPhase::Failed { .. });
            let has_attachments = !files.is_empty();
            draft.apply(if is_retry {
                hermes_core::design::DraftEvent::RetryRequested { has_attachments }
            } else {
                hermes_core::design::DraftEvent::SendRequested { has_attachments }
            });
            if !self.draft_store.save_or_vanish(draft, crate::draft_store::now_secs()) {
                draft.apply(hermes_core::design::DraftEvent::StepFailed {
                    message: "Could not save draft.".into(),
                });
                self.draft_store.save_or_vanish(draft, crate::draft_store::now_secs());
                self.notice = "Could not save draft. Check available disk space.".into();
                self.update_composer(cx);
                return;
            }
            let cached_prepared = draft.uploaded_batch.clone();
            let id = draft.id.clone();
            let req = Request::SendDraft {
                draft_id: draft.id.clone(),
                gateway: draft.gateway.clone(),
                profile: draft.profile.clone(),
                options: draft.create_options(),
                existing_session_id: plan.existing_session_id,
                needs_upload: plan.needs_upload,
                cached_prepared,
                text: trimmed,
                files,
            };
            self.notice = hermes_core::design::draft_starting_status();
            if !self.send(req, cx) {
                self.update_draft_send(&id, |draft| {
                    draft.apply(hermes_core::design::DraftEvent::StepFailed {
                        message: "The gateway worker stopped.".into(),
                    });
                });
            }
            self.update_composer(cx);
            cx.notify();
            return;
        }
        if !self.connected
            || self.session.is_none()
            || !self.can_switch()
            || !self.history_view().send_ready()
            || !hermes_core::design::held_picks_is_empty(self.chat.held.clone())
        {
            return;
        }
        if let Some(platform) = self.closed_on() {
            self.notice = format!("This chat is closed in {platform}; it takes no more messages.");
            cx.notify();
            return;
        }
        let display = text.clone();
        let text = self.apply_bot_middleware(text);
        if text.starts_with('/') && self.chat.attachments.is_empty() {
            self.run_slash(text, cx);
        } else if !text.is_empty() || !self.chat.attachments.is_empty() {
            if self.chat.submit.sending {
                // One send at a time: keep the words.
                self.composer
                    .update(cx, |input, cx| input.restore_draft(display, cx));
            } else {
                // While a turn runs the gateway queues it behind.
                self.send_prompt(text, display, true, cx);
            }
        }
    }

    fn retry_reply(&mut self, cx: &mut Context<Self>) {
        if self.history_actions() && self.closed_on().is_none() {
            self.run_slash(crate::chat_view::RETRY_COMMAND.into(), cx);
        }
    }

    fn run_slash(&mut self, command: String, cx: &mut Context<Self>) {
        if self.send(
            Request::Slash {
                gateway: self.chat.gateway.clone(),
                id: self.chat.id.clone(),
                profile: self.chat.profile.clone(),
                command,
                running: self.chat.streaming,
            },
            cx,
        ) {
            self.busy = true;
            self.opening = None;
            self.opening_events = Some(Vec::new());
            self.update_composer(cx);
        }
    }

    fn send_prompt(&mut self, text: String, display: String, from_composer: bool, cx: &mut Context<Self>) {
        let attempt = self.chat.submit.next_attempt();
        let files = if from_composer { self.chat.attachments.clone() } else { Vec::new() };
        if self.send(
            Request::Send {
                gateway: self.chat.gateway.clone(),
                id: self.chat.id.clone(),
                profile: self.chat.profile.clone(),
                attempt,
                text,
                files: files.clone(),
                messaging: self.on_messaging(),
            },
            cx,
        ) {
            let attachments = if from_composer {
                std::mem::take(&mut self.chat.attachments)
            } else {
                Vec::new()
            };
            let starts_turn = !self.chat.streaming;
            let draft = crate::chat_submit::ChatDraft::new(display, attachments);
            self.chat.submit.commit_begin(attempt, draft, starts_turn);
            if starts_turn {
                self.chat.turn = self.chat.turn.wrapping_add(1);
                self.chat.set_streaming(true);
                self.chat.transcript.begin_turn();
            }
            self.notice = if files.is_empty() {
                "Sending…"
            } else {
                "Uploading attachments…"
            }
            .into();
            self.update_composer(cx);
        } else if from_composer {
            self.composer
                .update(cx, |input, cx| input.restore_draft(display, cx));
        } else {
            let notice = self.notice.clone();
            self.recover_unsent_text(display, notice, cx);
        }
    }

    fn recover_unsent_text(&mut self, text: String, notice: String, cx: &mut Context<Self>) {
        let current = self.current_chat_draft(cx);
        let kept_newer = !current.is_empty() && !text.trim().is_empty();
        if let Some(draft) = self.chat.submit.recover_unsent_text(text, notice.clone(), &current) {
            self.apply_chat_draft(draft, cx);
            self.notice = notice;
        } else if kept_newer {
            self.notice = format!(
                "{notice} Your newer draft was kept; restore the unsent message below."
            );
        } else {
            self.notice = notice;
        }
        self.update_composer(cx);
    }

    fn apply_slash(
        &mut self,
        result: Result<slash::Outcome, String>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        if let Some(events) = self.opening_events.take() {
            self.replay_open_events(events, cx);
        }
        match result {
            Ok(slash::Outcome::Notice(text)) => self.chat.transcript.push_notice(text, hermes_core::design::NoticeLevel::Info),
            Ok(slash::Outcome::Prefill(text)) => {
                self.composer.update(cx, |input, cx| {
                    let current = &input.content;
                    let text = if current.is_empty() {
                        text
                    } else {
                        format!("{current}{text}")
                    };
                    input.replace_all_undoable(text, window, cx);
                });
            }
            Ok(slash::Outcome::RecoverDraft { text, notice }) => {
                self.recover_unsent_text(text, notice, cx);
            }
            // Retry returns the rewound text here. Slash commands never own staged files.
            Ok(slash::Outcome::Send { text, display }) => {
                if self.chat.submit.sending || self.closed_on().is_some() {
                    self.recover_unsent_text(display, "Couldn't send the message.".into(), cx);
                } else {
                    self.send_prompt(text, display, false, cx);
                }
            }
            Ok(slash::Outcome::Title(title)) => self.chat.title = title,
            Ok(slash::Outcome::ConfirmModel {
                model,
                provider,
                detail,
            }) => {
                self.chat.model_confirmation = Some((model, provider, detail));
            }
            Ok(slash::Outcome::Stop) => self.stop(cx),
            Ok(slash::Outcome::Open { .. } | slash::Outcome::New(_)) => {}
            Err(error) => self.notice = error,
        }
    }

    fn current_chat_draft(&self, cx: &Context<Self>) -> crate::chat_submit::ChatDraft {
        let text = if self.background {
            self.chat.draft.clone()
        } else {
            self.composer.read(cx).content.clone()
        };
        crate::chat_submit::ChatDraft::new(text, self.chat.attachments.clone())
    }

    fn apply_chat_draft(
        &mut self,
        draft: crate::chat_submit::ChatDraft,
        cx: &mut Context<Self>,
    ) {
        self.chat.attachments = draft.attachments;
        if self.background {
            self.chat.draft = draft.text;
        } else {
            self.composer
                .update(cx, |input, cx| input.restore_draft(draft.text, cx));
        }
    }

    fn remove_optimistic_row(&mut self, remove_row: Option<usize>) {
        if let Some(row) = remove_row
            && self.chat.transcript.remove_optimistic_user(row)
            && let Some(in_flight) = &mut self.chat.prompt_in_flight
            && *in_flight > row
        {
            *in_flight -= 1;
        }
    }

    fn apply_submitted_outcome(
        &mut self,
        outcome: crate::chat_submit::SubmittedOutcome,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            crate::chat_submit::SubmittedOutcome::Admitted { staging_notes } => {
                for note in staging_notes {
                    self.chat.transcript.push_notice(note, hermes_core::design::NoticeLevel::Info);
                }
                if self.chat.streaming && !self.chat.transcript.has_activity() {
                    self.notice = "Waiting for reply…".into();
                }
            }
            crate::chat_submit::SubmittedOutcome::RestoreToComposer {
                starts_turn,
                draft,
                remove_row,
                notice,
            } => {
                if starts_turn {
                    self.chat.set_streaming(false);
                    self.chat.transcript.finish_turn(None);
                }
                self.remove_optimistic_row(remove_row);
                self.apply_chat_draft(draft, cx);
                self.notice = notice;
                self.update_composer(cx);
            }
            crate::chat_submit::SubmittedOutcome::Retained {
                starts_turn,
                remove_row,
                notice,
            } => {
                if starts_turn {
                    self.chat.set_streaming(false);
                    self.chat.transcript.finish_turn(None);
                }
                self.remove_optimistic_row(remove_row);
                self.notice = notice;
                self.update_composer(cx);
            }
            crate::chat_submit::SubmittedOutcome::AmbiguousKeepRow {
                starts_turn,
                warning,
            } => {
                if starts_turn {
                    self.chat.set_streaming(false);
                    self.chat.transcript.finish_turn(None);
                }
                self.chat.transcript.push_notice(warning.clone(), hermes_core::design::NoticeLevel::Warning);
                self.notice = warning;
                self.update_composer(cx);
            }
            crate::chat_submit::SubmittedOutcome::ErrorOnly {
                starts_turn,
                notice,
            } => {
                if starts_turn {
                    self.chat.set_streaming(false);
                    self.chat.transcript.finish_turn(None);
                }
                self.notice = notice;
                self.update_composer(cx);
            }
        }
    }

    fn handle_pending_connection_loss(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let Some(outcome) = self.chat.submit.on_connection_loss(message) else {
            return false;
        };
        self.send(
            Request::CancelSend {
                gateway: self.chat.gateway.clone(),
                id: self.chat.id.clone(),
                attempt: outcome.cancel_attempt,
            },
            cx,
        );
        self.chat
            .transcript
            .push_notice(outcome.warning.clone(), hermes_core::design::NoticeLevel::Warning);
        self.notice = outcome.warning;
        true
    }

    fn restore_retained_chat_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        let current = self.current_chat_draft(cx);
        if let Some(restored) = self.chat.submit.restore_retained(index, current) {
            self.apply_chat_draft(restored, cx);
            self.update_composer(cx);
        }
    }

    fn discard_retained_chat_draft(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.chat.submit.discard_retained(index) {
            cx.notify();
        }
    }

    fn session_key(&self) -> Option<(String, String)> {
        self.session.is_some().then(|| self.chat.key())
    }

    fn choose_attachments(&mut self, cx: &mut Context<Self>) {
        if !self.can_attach() {
            return;
        }
        let key = self.chat.key();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = selection.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.chat.key() != key || !this.can_attach() {
                    return;
                }
                match result {
                    Ok(Some(paths)) => this.attach_paths(&paths, cx),
                    Err(error) => this.notice = error.to_string(),
                    Ok(None) => {}
                }
                this.update_composer(cx);
            });
        })
        .detach();
    }

    fn media_key(&self, entry: &TranscriptFile) -> Option<MediaKey> {
        if let Some(local) = &entry.local {
            return Some(MediaKey::Local(local.clone()));
        }
        if classify_remote(&entry.file.path) != RemoteFileAction::GatewayPath {
            return None;
        }
        let resolved = resolve_gateway_path(&entry.file.path, self.chat.cwd.as_deref())?;
        Some(MediaKey::Gateway {
            gateway: self.chat.gateway.clone(),
            path: resolved,
        })
    }

    /// Asks the gateway for the pictures and videos a row shows that are not here yet.
    /// Remote `http(s)://` URLs are never auto-fetched and remote `file://` URIs are never read.
    fn fetch_media(&mut self, index: usize, cx: &mut Context<Self>) {
        for entry in self.chat.transcript.media(index) {
            let Some(key) = self.media_key(&entry) else {
                continue;
            };
            if crate::media::get(cx, &key).is_some() {
                continue;
            }
            let (id, profile) = match &key {
                MediaKey::Local(_) => (None, None),
                MediaKey::Gateway { .. } => {
                    if self.chat.gateway.is_empty() {
                        continue;
                    }
                    (Some(self.chat.id.clone()), Some(self.chat.profile.clone()))
                }
            };
            crate::media::set(cx, key.clone(), crate::media::Media::Loading);
            self.send(
                Request::Media {
                    key,
                    id,
                    profile,
                    kind: entry.file.kind,
                },
                cx,
            );
        }
    }

    /// A picture fills the window over the chat; a video plays in the player window.
    fn show_media(&mut self, entry: &TranscriptFile, cx: &mut Context<Self>) {
        let Some(key) = self.media_key(entry) else {
            return;
        };
        let Some(crate::media::Media::Ready(preview)) = crate::media::get(cx, &key) else {
            return;
        };
        if entry.file.kind == hermes_core::MessageFileKind::Video {
            if let Err(error) = crate::player::play(
                &preview.file,
                &entry.file.name,
                preview.width,
                preview.height,
            ) {
                self.notice = error;
            }
        } else {
            self.viewer = Some(viewer::Viewer::new(entry.file.name.clone(), preview));
        }
        cx.notify();
    }

    /// Shows a short notice to the owner, such as "Link copied.".
    pub(crate) fn show_notice(&mut self, notice: &str, cx: &mut Context<Self>) {
        self.notice = notice.into();
        cx.notify();
    }

    fn preview_file(&mut self, entry: &TranscriptFile, window: &mut Window, cx: &mut Context<Self>) {
        // Local attachments NEVER go to WebKit (D7).
        if let Some(local) = &entry.local {
            cx.open_with_system(local);
            return;
        }
        match classify_remote(&entry.file.path) {
            RemoteFileAction::ExternalBrowser => {
                if !crate::links::open(entry.file.path.trim(), window, cx) {
                    self.notice = "Blocked unsupported file link in transcript.".into();
                    cx.notify();
                }
                return;
            }
            RemoteFileAction::Blocked => {
                self.notice = "Blocked unsupported file link in transcript.".into();
                cx.notify();
                return;
            }
            RemoteFileAction::GatewayPath => {}
        }
        self.open_preview(
            &entry.file.path,
            Some(&entry.file.name),
            crate::preview_model::PreviewProvenance::File,
            cx,
        );
    }

    fn open_file(&mut self, entry: &TranscriptFile, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(local) = &entry.local {
            cx.open_with_system(local);
            return;
        }
        match classify_remote(&entry.file.path) {
            RemoteFileAction::ExternalBrowser => {
                if !crate::links::open(entry.file.path.trim(), window, cx) {
                    self.notice = "Blocked unsupported file link in transcript.".into();
                    cx.notify();
                }
                return;
            }
            RemoteFileAction::Blocked => {
                self.notice = "Blocked unsupported file link in transcript.".into();
                cx.notify();
                return;
            }
            RemoteFileAction::GatewayPath => {}
        }
        let Some(key) = self.session_key() else {
            return;
        };
        let profile = self.chat.profile.clone();
        let Some(path) = resolve_gateway_path(&entry.file.path, self.chat.cwd.as_deref()) else {
            self.notice = "The gateway did not provide a directory for this file.".into();
            cx.notify();
            return;
        };
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let directory = if directory.join("Downloads").is_dir() {
            directory.join("Downloads")
        } else {
            directory
        };
        let name = PathBuf::from(&entry.file.name);
        let suggestion = name
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Download");
        let selection = cx.prompt_for_new_path(&directory, Some(suggestion));
        cx.spawn(async move |this, cx| {
            let Ok(result) = selection.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.session_key().as_ref() != Some(&key) || this.busy {
                    return;
                }
                match result {
                    Ok(Some(destination)) => {
                        if let Ok(destination) = destination.into_os_string().into_string() {
                            this.send(
                                Request::Download {
                                    gateway: key.0.clone(),
                                    id: key.1.clone(),
                                    profile: profile.clone(),
                                    path,
                                    destination,
                                },
                                cx,
                            );
                        } else {
                            this.notice = "This destination uses an unsupported filename.".into();
                        }
                    }
                    Err(error) => this.notice = error.to_string(),
                    Ok(None) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        if self.requests.send(request).is_ok() {
            return true;
        }
        self.connected = false;
        self.cancel_project_reads();
        self.notice = "The gateway worker stopped.".into();
        self.update_composer(cx);
        false
    }

    /// Looking elsewhere is held only while the window itself is changing something: a chat's
    /// own send or prompt carries on when it is set aside.
    fn can_switch(&self) -> bool {
        !self.busy && !self.editing
    }

    pub(super) fn is_gateway_paused(&self, id: &str) -> bool {
        self.gateways
            .iter()
            .any(|gateway| gateway.id == id && gateway.paused)
    }

    fn is_gateway_signed_out(&self, id: &str) -> bool {
        self.gateways.iter().any(|g| g.id == id && crate::gateway_auth::is_password_signed_out(g))
    }

    pub(super) fn current_gateway_paused(&self) -> bool {
        self.gateway
            .as_deref()
            .is_some_and(|id| self.is_gateway_paused(id))
    }

    pub(super) fn set_gateway_paused(&mut self, id: String, paused: bool, cx: &mut Context<Self>) {
        let foreground = !paused && self.gateway.as_ref() == Some(&id);
        self.send(Request::SetPaused { id, paused, foreground }, cx);
    }

    /// The shown gateway, when it is down or waiting to try again and can be reconnected.
    fn reconnectable(&self) -> Option<String> {
        self.gateway.clone().filter(|id| {
            !self.connected
                && !self.is_gateway_paused(id)
                && !self.is_gateway_signed_out(id)
                && self.can_switch()
                && !matches!(self.statuses.get(id), Some(ConnectionStatus::Connecting))
        })
    }

    fn can_edit(&self) -> bool {
        self.connected && self.can_switch()
    }

    /// Messages offer Rewind, Retry and Branch (R7): connected, no turn running or on its way,
    /// nothing being changed, and the live history shown rather than a cached copy.
    fn history_actions(&self) -> bool {
        self.can_edit()
            && self.session.is_some()
            && !self.chat.streaming
            && !self.chat.submit.sending
            && !self.chat.stale
            && self.chat.prompt_in_flight.is_none()
    }

    fn clear_sidebar_extras(&mut self, cx: &mut Context<Self>) {
        self.projects.clear();
        self.project_lists.clear();
        self.projects_requested = false;
        self.archived = None;
        self.topic_names.clear();
        self.pin_writes.clear();
        self.renaming = false;
        self.editing = false;
        self.confirm_delete = None;
        self.project_form = None;
        self.project_menu = None;
        self.project_busy = false;
        self.moving = None;
        self.bots = None;
        self.bots_sheet_open = false;
        self.bot_chats = None;
        self.bot_form = None;
        self.bot_menu = None;
        self.bot_busy = false;
        self.deleting_bot = None;
        self.bot_models = None;
        self.routines.clear();
        self.routines_open = None;
        self.bot_seen.clear();
        self.bot_unread.clear();
        self.groups.clear(cx);
        self.sync_group_composer(cx);
        self.more_open = false;
        self.preview_overflow_open = false;
        self.inspector = Inspector::default();
    }

    fn profile_names(&self) -> Vec<String> {
        self.profiles
            .iter()
            .map(|group| group.profile.name.clone())
            .collect()
    }

    fn request_projects(&mut self, cx: &mut Context<Self>) {
        self.projects_requested = true;
        let profiles = self.profile_names();
        if !profiles.is_empty() {
            self.send(Request::Projects(profiles), cx);
        }
    }

    /// The Projects tab's open projects, by `(profile, project id)`: none while another tab shows.
    fn shown_projects(&self) -> HashSet<(String, String)> {
        if self.tab != Tab::Projects {
            return HashSet::new();
        }
        let mut shown = HashSet::new();
        for (profile, projects) in &self.projects {
            let Ok(projects) = projects else { continue };
            for node in projects
                .tree
                .projects
                .iter()
                .filter(|node| !node.is_no_project)
            {
                if !self.collapsed.contains(&format!("{profile}/{}", node.id)) {
                    shown.insert((profile.clone(), node.id.clone()));
                }
            }
        }
        shown
    }

    fn project_list(&self, key: &(String, String)) -> ProjectList {
        self.project_lists.get(key).cloned().unwrap_or_default()
    }

    fn cancel_project_reads(&mut self) {
        for list in self.project_lists.values_mut() {
            *list = hermes_core::project_list_disconnected(std::mem::take(list));
        }
    }

    /// Keeps `step`'s list and sends the read it names; the answer (`Update::ProjectSessions`) is
    /// the next step. The core's list rules decide (`hermes_core::project_list_*`): a refresh during
    /// "Load older" supersedes it, a refresh during a refresh is queued, "Load older" during any
    /// read is ignored, an answer to a superseded read is dropped, a refused cursor reads the first
    /// page again.
    fn step_project(
        &mut self,
        key: (String, String),
        step: ProjectListStep,
        cx: &mut Context<Self>,
    ) {
        let gateway = self.connected.then(|| self.gateway.clone()).flatten();
        let step = hermes_core::project_list_if_connected(step, gateway.is_some());
        self.project_lists.insert(key.clone(), step.list);
        let (Some(read), Some(gateway)) = (step.read, gateway) else {
            return;
        };
        let generation = read.generation;
        let (profile, project) = key.clone();
        if !self.send(
            Request::ProjectSessions {
                gateway,
                profile,
                project,
                read,
            },
            cx,
        ) {
            let list = self.project_list(&key);
            self.step_project(
                key,
                hermes_core::project_list_answered(list, generation, None),
                cx,
            );
        }
    }

    /// The open projects on screen read their own chats unless held and nothing moved since (the
    /// tab shown, a project opened, the trees read): the sidebar's rows hold only some of them.
    fn show_projects(&mut self, cx: &mut Context<Self>) {
        for key in self.shown_projects() {
            let step = hermes_core::project_list_shown(self.project_list(&key));
            self.step_project(key, step, cx);
        }
    }

    /// The lists moved (`sessions.changed`, any sync): the open projects on screen read their chats
    /// again; the others held are marked stale and read when they show.
    fn projects_moved(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown_projects();
        let keys: HashSet<(String, String)> = self
            .project_lists
            .keys()
            .cloned()
            .chain(shown.iter().cloned())
            .collect();
        for key in keys {
            let step =
                hermes_core::project_list_moved(self.project_list(&key), shown.contains(&key));
            self.step_project(key, step, cx);
        }
    }

    /// "Load older chats": ignored while a read of the project is on its way.
    fn load_older_project_sessions(&mut self, key: (String, String), cx: &mut Context<Self>) {
        let step = hermes_core::project_list_older(self.project_list(&key));
        self.step_project(key, step, cx);
    }

    fn request_archived(&mut self, cx: &mut Context<Self>) {
        let profiles = self.profile_names();
        if profiles.is_empty() {
            self.archived = Some(Ok(Vec::new()));
        } else if self.send(Request::Archived(profiles), cx) {
            self.archived = None;
        }
    }

    /// The shown chat's platform when it closed the chat there (a newer session took it over):
    /// it then takes no more messages.
    fn closed_on(&self) -> Option<String> {
        self.session
            .as_ref()
            .and_then(|(id, _)| self.listed_row(id))
            .filter(|row| row.ended)
            .map(|row| sidebar::platform_name(row.source.as_deref()))
    }

    /// Whether the open chat came from a messaging platform such as Telegram: the gateway
    /// stages files only for its own chats, so PDFs there go as page pictures.
    fn on_messaging(&self) -> bool {
        self.session.as_ref().is_some_and(|(id, _)| {
            self.profiles
                .iter()
                .any(|group| group.messaging.iter().any(|row| &row.session_id == id))
        })
    }

    /// The sidebar's row for a session, from any list it appears in.
    fn listed_row(&self, id: &str) -> Option<&SessionSummary> {
        self.profiles
            .iter()
            .flat_map(|group| group.sessions.iter().chain(&group.messaging))
            .find(|row| row.session_id == id)
    }

    fn edit_session(
        &mut self,
        id: String,
        profile: String,
        edit: SessionEdit,
        cx: &mut Context<Self>,
    ) {
        if matches!(edit, SessionEdit::Delete)
            && let Some(gateway) = &self.gateway
        {
            self.store.forget_chat(gateway, &id);
        }
        let pin = match edit {
            SessionEdit::Pin(pinned) => Some(pinned),
            _ => None,
        };
        if self.can_edit()
            && self.send(
                Request::Edit {
                    id: id.clone(),
                    profile,
                    edit,
                },
                cx,
            )
        {
            self.editing = true;
            // The row moves at once, as in the Swift app; a refusal moves it back.
            if let Some(pinned) = pin {
                self.pin_writes.insert(id.clone(), (pinned, Instant::now()));
                self.set_row_pinned(&id, pinned);
            }
            cx.notify();
        }
    }

    fn set_row_pinned(&mut self, id: &str, pinned: bool) {
        for row in self
            .profiles
            .iter_mut()
            .flat_map(|group| group.sessions.iter_mut().chain(group.messaging.iter_mut()))
            .filter(|row| row.session_id == id)
        {
            row.pinned = pinned;
        }
    }

    /// A read that confirms a pin releases its guard; one that contradicts it is overruled
    /// while the guard lasts (the core's `FLAG_WRITE_GUARD_SECS`).
    fn reapply_pin_writes(&mut self) {
        let guard = Duration::from_secs(hermes_core::live_sync::FLAG_WRITE_GUARD_SECS);
        let writes = std::mem::take(&mut self.pin_writes);
        for (id, (pinned, at)) in writes {
            if at.elapsed() >= guard {
                continue;
            }
            match self.listed_row(&id).map(|row| row.pinned) {
                Some(listed) if listed == pinned => {}
                Some(_) => {
                    self.set_row_pinned(&id, pinned);
                    self.pin_writes.insert(id, (pinned, at));
                }
                None => {
                    self.pin_writes.insert(id, (pinned, at));
                }
            }
        }
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = true;
        let title = self.chat.title.clone();
        self.rename_input.update(cx, |input, cx| {
            input.restore_draft(title, cx);
            window.focus(&input.focus_handle(cx), cx);
        });
        cx.notify();
    }

    fn finish_rename(&mut self, text: String, cx: &mut Context<Self>) {
        self.renaming = false;
        let title = text.trim().to_owned();
        if let Some((id, profile)) = self.session.clone()
            && !title.is_empty()
            && title != self.chat.title
        {
            self.edit_session(id, profile, SessionEdit::Rename(title), cx);
        }
        cx.notify();
    }

    fn edited(
        &mut self,
        id: String,
        edit: SessionEdit,
        result: Result<Option<String>, String>,
        cx: &mut Context<Self>,
    ) {
        self.editing = false;
        let updated_value = match result {
            Ok(value) => value,
            Err(error) => {
                if let SessionEdit::Pin(pinned) = edit {
                    self.pin_writes.remove(&id);
                    self.set_row_pinned(&id, !pinned);
                }
                self.notice = error;
                return;
            }
        };
        let open = self
            .session
            .as_ref()
            .is_some_and(|(session, _)| session == &id);
        if edit.removes()
            && let Some(gateway) = &self.gateway
        {
            let key = (gateway.clone(), id.clone());
            if let Some(mut removed) = self.live.remove(&key)
                && let Some(attempt) = removed.submit.take_cancel_attempt()
            {
                self.send(
                    Request::CancelSend {
                        gateway: key.0.clone(),
                        id: key.1.clone(),
                        attempt,
                    },
                    cx,
                );
            }
            if let Some(attempt) = self.detached_submits.remove_chat(&key) {
                self.send(
                    Request::CancelSend {
                        gateway: key.0.clone(),
                        id: key.1.clone(),
                        attempt,
                    },
                    cx,
                );
            }
            self.badge.remove_session(&key);
            self.tabs.retain(|tab| *tab != key);
            if self.split.as_ref().is_some_and(|split| split.key == key) {
                self.split = None;
            }
        }
        if let SessionEdit::Move(path) = &edit {
            let cwd = updated_value.unwrap_or_else(|| path.clone());
            if open {
                self.chat.cwd = Some(cwd);
                self.sync_workspace(cx);
            } else if let Some(gateway) = &self.gateway
                && let Some(chat) = self.live.get_mut(&(gateway.clone(), id.clone()))
            {
                chat.cwd = Some(cwd);
            }
            self.request_projects(cx);
        } else if open {
            match &edit {
                SessionEdit::Rename(text) => {
                    self.chat.title = updated_value
                        .filter(|t| !t.trim().is_empty())
                        .unwrap_or(text.clone())
                }
                edit if edit.removes() => self.close_chat(cx),
                _ => {}
            }
        }
        if self.archived.is_some() && matches!(edit, SessionEdit::Archive(_) | SessionEdit::Delete)
        {
            self.request_archived(cx);
        }
    }

    /// The open chat was archived or deleted: show the empty chat area.
    fn close_chat(&mut self, cx: &mut Context<Self>) {
        if self.session.is_some() {
            let key = self.chat.key();
            if let Some(attempt) = self.chat.submit.take_cancel_attempt() {
                self.send(
                    Request::CancelSend {
                        gateway: key.0.clone(),
                        id: key.1.clone(),
                        attempt,
                    },
                    cx,
                );
            }
            self.badge.remove_session(&key);
            self.tabs.retain(|tab| *tab != key);
        }
        self.session = None;
        self.chat = Chat::default();
        self.sync_workspace(cx);
        self.composer
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
    }

    fn can_control(&self) -> bool {
        self.connected
            && self.chat.streaming
            && !self.busy
            && self.session.is_some()
            && self.chat.prompt_in_flight.is_none()
            && self.chat.stop_in_flight.is_none()
    }

    fn can_stop(&self) -> bool {
        self.can_control() && (!self.chat.submit.sending || self.chat.transcript.has_activity())
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.can_stop()
            && self.send(
                Request::Stop {
                    gateway: self.chat.gateway.clone(),
                    id: self.chat.id.clone(),
                    profile: self.chat.profile.clone(),
                },
                cx,
            )
        {
            self.chat.stop_in_flight = Some(self.chat.turn);
            self.update_composer(cx);
        }
    }

    fn answer_approval(&mut self, row: usize, choice: Choice, target: &crate::approval::Target, cx: &mut Context<Self>) {
        let Some(current) = self.chat.transcript.approval_target(row) else { return };
        if &current != target {
            if current.id == target.id && current.generation > target.generation
                && self.chat.transcript.open_prompt_id(row).is_some()
            {
                self.show_notice("This request changed. Review it again.", cx);
            }
            return;
        }
        if !self.can_control() || self.chat.transcript.approval_id(row, choice).is_none() {
            return;
        }
        if self.send(
            Request::AnswerApproval {
                gateway: self.chat.gateway.clone(),
                id: self.chat.id.clone(),
                row,
                target: target.clone(),
                choice,
            },
            cx,
        ) {
            self.chat.prompt_in_flight = Some(row);
            self.chat.transcript.press_approval(row, choice);
            self.update_composer(cx);
        }
    }

    fn clarify_action(&mut self, row: usize, action: ClarifyAction, cx: &mut Context<Self>) {
        if !self.can_control() {
            return;
        }
        if let Some((prompt_id, answer)) = self.chat.transcript.clarify_action(row, action, cx)
            && self.send(
                Request::AnswerClarify {
                    gateway: self.chat.gateway.clone(),
                    id: self.chat.id.clone(),
                    row,
                    prompt_id,
                    answer,
                },
                cx,
            )
        {
            self.chat.prompt_in_flight = Some(row);
        }
        self.update_composer(cx);
    }

    fn secure_action(&mut self, row: usize, skip: bool, cx: &mut Context<Self>) {
        if !self.can_control() {
            return;
        }
        self.chat.transcript.mark_secure_skip(row, skip);
        let Some(prompt) = self.chat.transcript.secure_prompt(row) else {
            return;
        };
        if skip {
            self.send_secure(row, zeroize::Zeroizing::new(String::new()), cx);
            return;
        }
        let (title, label) = prompt.dialog();
        let key = self.chat.key();
        self.chat.prompt_in_flight = Some(row);
        self.update_composer(cx);
        let answer = cx
            .background_executor()
            .spawn(async move { secure::read(&title, &label) });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                // The password goes only to the chat that asked, and only while it is shown:
                // the worker sends it to the chat the window shows.
                let shown = this.shows(&key);
                this.with_chat(&key, cx, |this, cx| {
                    if this.chat.prompt_in_flight != Some(row) {
                        return;
                    }
                    this.chat.prompt_in_flight = None;
                    match answer {
                        Ok(Some(value)) if shown && this.can_control() => {
                            this.send_secure(row, value, cx)
                        }
                        Err(error) => {
                            this.chat.transcript.secure_answered(row, Err(error));
                            this.sync_chat_waiting();
                        }
                        _ => {}
                    }
                });
                this.update_composer(cx);
            });
        })
        .detach();
    }

    fn send_secure(
        &mut self,
        row: usize,
        value: zeroize::Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = self.chat.transcript.secure_prompt(row) else {
            return;
        };
        let id = prompt.id().to_owned();
        let sudo = prompt.is_sudo();
        if self.send(
            Request::AnswerSecure {
                gateway: self.chat.gateway.clone(),
                session: self.chat.id.clone(),
                row,
                id,
                sudo,
                value,
            },
            cx,
        ) {
            self.chat.prompt_in_flight = Some(row);
            self.update_composer(cx);
        }
    }

    fn connect(&mut self, id: String, cx: &mut Context<Self>) {
        self.connect_gateway(id, false, cx);
    }

    pub(super) fn swap_gateway_context(&mut self, id: String, cx: &mut Context<Self>) {
        if self.gateway.as_ref() != Some(&id) {
            self.leave_active_draft(cx);
        }
        self.leave_failed_open(cx);
        self.park(cx);
        self.save_open_group_draft(cx);
        if self.gateway.as_deref() != Some(id.as_str()) {
            self.kanban.on_gateway_switch(&id);
        }
        self.close_kanban(cx);
        if let Some(previous) = self.gateway.take() {
            self.sidebars
                .insert(previous, std::mem::take(&mut self.profiles));
        }
        self.profiles = self
            .sidebars
            .remove(&id)
            .filter(|profiles| !profiles.is_empty())
            .or_else(|| self.store.lists(&id))
            .unwrap_or_default();
        self.gateway = Some(id);
        self.clear_sidebar_extras(cx);
        self.sync_workspace(cx);
    }

    fn abort_active_chat_turn(&mut self, message: &str, mark_stale: bool, cx: &mut Context<Self>) -> bool {
        let handled = self.handle_pending_connection_loss(message, cx);
        self.chat.submit.sending = false;
        self.chat.set_streaming(false);
        if mark_stale {
            self.chat.stale = true;
        }
        self.chat.transcript.finish_turn(None);
        handled
    }

    /// Shows a gateway: paused gateways open cached lists read-only without dialing (D4);
    /// active gateways connect in place while others keep their connections and chats.
    pub(super) fn connect_gateway(&mut self, id: String, force: bool, cx: &mut Context<Self>) {
        let paused = self.is_gateway_paused(&id);
        let signed_out = self.is_gateway_signed_out(&id);
        let skip = paused || signed_out;
        if !skip && !self.send(Request::Connect { id: id.clone(), force }, cx) {
            return;
        }
        if !skip && let Some((p, _)) = &mut self.pending_kanban_tap && p.target.gateway == id {
            (p.connect_requested, p.connect_settled) = (true, false);
        }
        self.swap_gateway_context(id, cx);
        self.palette_hits.clear();
        self.palette_query.clear();
        self.palette_status.clear();
        self.notice = if paused { "Gateway is paused." } else if signed_out { "Signed out. Sign in to connect." } else { "Connecting…" }.into();
        self.connected = false;
        self.busy = !skip;
        self.drop_opening(cx);
        self.sync_settings(cx);
        self.update_composer(cx);
    }

    /// Shows a chat of the listed gateway, from a sidebar row or a search hit.
    fn open_chat(&mut self, id: String, profile: String, cx: &mut Context<Self>) {
        if let Some(gateway) = self.gateway.clone() {
            self.focus_chat((gateway, id), profile, cx);
        }
    }

    fn open(&mut self, request: Request, cx: &mut Context<Self>) {
        self.deferred_share_landing = None;
        let _ = self.open_request(request, cx);
    }

    pub(super) fn open_for_share(
        &mut self,
        request: Request,
        share: crate::share::PendingDesktopShare,
        cx: &mut Context<Self>,
    ) {
        self.deferred_share_landing = None;
        if self.open_request(request, cx) {
            self.deferred_share_landing = Some(share);
        }
    }

    /// Asks for a chat. The caller switches to it in the same frame (`begin_opening` and
    /// friends, §3o.B): the screen says it is loading, never the status line.
    fn open_request(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        self.leave_active_draft(cx);
        self.drop_opening(cx);
        if self.send(request, cx) {
            self.close_kanban(cx);
            self.busy = true;
            self.opening_events = Some(Vec::new());
            self.notice.clear();
            self.update_composer(cx);
            true
        } else {
            false
        }
    }

    fn receive(&mut self, update: Update, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.receive_update(update, window.as_deref_mut(), cx);
        if self.pending_kanban_tap.is_some() {
            self.advance_pending_kanban_tap(window, cx);
        }
    }

    fn receive_update(&mut self, update: Update, window: Option<&mut Window>, cx: &mut Context<Self>) {
        match update {
            Update::For(key, update) if self.active_draft.is_some() && self.chat.key() == key => {
                if let Update::Composed(done) = *update {
                    self.composed(*done, window.as_deref(), cx);
                }
            }
            // The model list asked for the chat on its way, which has the composer (§3o.C).
            Update::For(key, update)
                if self.opening.as_ref().is_some_and(|opening| opening.lent && opening.key == key)
                    && matches!(
                        update.as_ref(),
                        Update::Composed(done)
                            if matches!(done.as_ref(), crate::composing::ComposeDone::Models(_))
                    ) =>
            {
                if let Update::Composed(done) = *update
                    && let crate::composing::ComposeDone::Models(result) = *done
                    && let Some(opening) = self.opening.as_mut()
                {
                    opening.models = Some(result);
                }
                cx.notify();
                return;
            }
            Update::For(key, update) => {
                if self.chat_for(&key).is_some() {
                    self.with_chat(&key, cx, |this, cx| this.receive_update(*update, window, cx));
                } else {
                    match *update {
                        Update::PromptReady { attempt, notes } => {
                            self.detached_submits.on_prompt_ready(&key, attempt, notes);
                        }
                        Update::Submitted { attempt, result } => {
                            self.detached_submits.on_submitted(&key, attempt, result);
                        }
                        Update::Stopped(Ok(())) => {
                            self.detached_submits.on_stopped(&key);
                        }
                        _ => {}
                    }
                    return;
                }
            }
            Update::Composed(done) => self.composed(*done, window.as_deref(), cx),
            Update::Synced(gateway, result) => {
                self.syncing.remove(&gateway);
                if self.is_gateway_paused(&gateway) {
                    return;
                }
                if let Ok(profiles) = result {
                    self.keep_lists(&gateway, &profiles, cx);
                    if self.gateway.as_ref() == Some(&gateway) {
                        self.profiles = profiles;
                        self.reapply_pin_writes();
                        // The lists moved: open projects re-read their chats, the others go stale.
                        self.projects_moved(cx);
                        if self.projects_requested || self.workspace_open {
                            self.request_projects(cx);
                        }
                    } else {
                        self.sidebars.insert(gateway, profiles);
                    }
                }
            }
            Update::Changed(gateway) => {
                if !self.is_gateway_paused(&gateway) {
                    self.sync_soon(gateway, cx);
                }
            }
            Update::Workspace { id, result } => {
                self.workspace
                    .update(cx, |workspace, cx| workspace.received(id, result, cx));
                return;
            }
            // Inside `For`: `self.chat` is the chat that asked. Another id is dropped.
            Update::Background { id, result } => {
                if self.chat.background.received(id, result, Instant::now()) {
                    self.background_timer.dirty = true;
                }
                return;
            }
            Update::Search { id, result } => {
                if self.palette_open && id == self.palette_search {
                    match result {
                        Ok(hits) => {
                            self.palette_status = if hits.is_empty() {
                                "No matching chats.".into()
                            } else {
                                String::new()
                            };
                            self.palette_hits = hits;
                        }
                        Err(error) => self.palette_status = error,
                    }
                    cx.notify();
                }
                return;
            }
            Update::Registry { id, result } => {
                self.settings.update(cx, |settings, cx| {
                    settings.registry_received(id, result, cx)
                });
            }
            Update::PasswordAuth { id, result } => {
                self.settings.update(cx, |s, cx| s.password_auth_received(id, result, cx));
            }
            Update::BotRelay(status) => {
                self.settings
                    .update(cx, |settings, cx| settings.relay_received(status, cx));
            }
            Update::P2p(update) => {
                self.settings
                    .update(cx, |settings, cx| settings.p2p_received(update, cx));
            }
            Update::P2pSuspended => {
                let p2p_ids: Vec<String> = self
                    .gateways
                    .iter()
                    .filter(|g| g.is_p2p())
                    .map(|g| g.id.clone())
                    .collect();
                if !p2p_ids.is_empty() {
                    self.workspace.update(cx, |w, cx| {
                        for id in &p2p_ids {
                            w.invalidate_gateway_preview_forwards(id, cx);
                        }
                    });
                }
            }
            Update::P2pResumed => {
                self.sync_workspace(cx);
            }
            Update::RegistryChanged(gateways) => {
                self.gateways = gateways;
                self.gateways_loaded = true;
                self.store
                    .keep_gateways(self.gateways.iter().map(|gateway| gateway.id.as_str()));
                self.group_drafts
                    .keep_gateways(self.gateways.iter().map(|gateway| gateway.id.as_str()));
                self.draft_store
                    .keep_gateways(self.gateways.iter().map(|gateway| gateway.id.as_str()));
                if self
                    .active_draft
                    .as_ref()
                    .is_some_and(|d| !self.gateways.iter().any(|g| g.id == d.gateway))
                {
                    self.active_draft = None;
                    self.chat.attachments.clear();
                    self.composer
                        .update(cx, |input, cx| input.restore_draft(String::new(), cx));
                }
                let was_kanban_open = self.kanban.open;
                self.kanban.keep_gateways(
                    self.gateways.iter().map(|gateway| gateway.id.as_str()),
                    self.gateway.as_deref(),
                );
                self.finish_kanban_needs(was_kanban_open, cx);
                let detached_cancels = self
                    .detached_submits
                    .keep_gateways(self.gateways.iter().map(|gateway| gateway.id.as_str()));
                for (gateway, id, attempt) in detached_cancels {
                    self.send(
                        Request::CancelSend {
                            gateway,
                            id,
                            attempt,
                        },
                        cx,
                    );
                }
                let removed: Vec<String> = self
                    .live
                    .keys()
                    .map(|key| key.0.clone())
                    .chain(self.sidebars.keys().cloned())
                    .filter(|id| !self.gateways.iter().any(|gateway| &gateway.id == id))
                    .collect();
                for id in removed {
                    self.drop_chats(&id, cx);
                    self.sidebars.remove(&id);
                }
                if self
                    .gateway
                    .as_ref()
                    .is_some_and(|id| !self.gateways.iter().any(|gateway| &gateway.id == id))
                {
                    if let Some(id) = self.gateway.take() {
                        self.drop_chats(&id, cx);
                    }
                    self.close_chat(cx);
                    self.close_kanban(cx);
                    self.profiles.clear();
                    self.clear_sidebar_extras(cx);
                    self.connected = false;
                    self.busy = false;
                    self.notice = "Select a saved gateway to connect.".into();
                }
                self.sync_settings(cx);
            }
            Update::PausedChanged { id, paused, foreground } => {
                if paused {
                    self.on_kanban_gateway_inactive(&id, cx);
                    self.statuses.insert(id.clone(), ConnectionStatus::Disconnected);
                    self.workspace.update(cx, |w, cx| w.invalidate_gateway_preview_forwards(&id, cx));
                    self.withdraw_gateway_alerts(&id);
                    self.resolve_parked_gateway_disconnect(&id, "Gateway is paused.", true, cx);
                    if let Some(events) = &mut self.opening_events { events.retain(|(key, _)| key.0 != id); }
                    if self.session.is_some() && self.chat.gateway == id {
                        self.abort_active_chat_turn("Gateway is paused.", true, cx);
                    }
                    if self.gateway.as_ref() == Some(&id) {
                        if let Some(next_id) = crate::p2p::pairing::next_unpaused_gateway(&self.gateways, &id) {
                            if matches!(self.statuses.get(&next_id), Some(ConnectionStatus::Connected)) {
                                self.show_gateway(next_id, cx);
                            } else {
                                self.connect_gateway(next_id, false, cx);
                            }
                        } else {
                            (self.connected, self.busy) = (false, false);
                            self.drop_opening(cx);
                            self.cancel_project_reads();
                            self.notice = "Gateway is paused.".into();
                            self.update_composer(cx);
                        }
                    }
                    self.sync_workspace(cx);
                } else if self.gateway.as_ref() == Some(&id) && !self.is_gateway_paused(&id) && !self.is_gateway_signed_out(&id) {
                    if foreground {
                        if !self.connected {
                            self.busy = true;
                            self.notice = "Connecting…".into();
                            self.update_composer(cx);
                        }
                    } else if !matches!(self.statuses.get(&id), Some(ConnectionStatus::Failed { .. })) {
                        self.connect_gateway(id, false, cx);
                    }
                }
            }
            Update::PausedFailed(error) => {
                self.notice = error.clone();
                self.settings
                    .update(cx, |settings, cx| settings.pause_failed(error, cx));
            }
            Update::DraftCreated {
                draft_id,
                gateway: _,
                session_id,
            } => {
                self.update_draft_send(&draft_id, |draft| {
                    let has_attachments = !draft.attachments.is_empty();
                    draft.apply(hermes_core::design::DraftEvent::SessionCreated {
                        session_id,
                        has_attachments,
                    });
                });
            }
            Update::DraftAttachmentsUploaded {
                draft_id,
                references,
                files,
                notes,
            } => {
                self.update_draft_send(&draft_id, |draft| {
                    draft.uploaded_batch = Some(crate::draft_store::UploadedDraftBatch {
                        references: Some(references),
                        files: files
                            .iter()
                            .map(crate::draft_store::UploadedAttachmentRow::from)
                            .collect(),
                        notes,
                    });
                    draft.apply(hermes_core::design::DraftEvent::AttachmentsUploaded);
                });
            }
            Update::DraftPromoted {
                draft_id,
                gateway,
                snapshot,
                text,
                attachments,
            } => {
                self.draft_store.remove(&draft_id);
                if self.active_draft.as_ref().is_some_and(|d| d.id == draft_id) {
                    let sid = snapshot.session_id.clone();
                    let profile = snapshot.profile.clone();
                    self.active_draft = None;
                    // Wire tabs, transcript, live session map, and workspace identically to Opened.
                    self.show(gateway.clone(), *snapshot, cx);
                    if self.chat.title == "Chat" {
                        self.chat.title = hermes_core::design::draft_default_title();
                    }
                    self.push_user(text, &attachments);
                    self.chat.set_streaming(true);
                    self.chat.attachments.clear();
                    self.composer
                        .update(cx, |input, cx| input.restore_draft(String::new(), cx));
                    self.notice.clear();
                    if !theme::reduce_motion() {
                        self.draft_just_promoted = true;
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(600))
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.draft_just_promoted = false;
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    let _ = self.send(
                        Request::AdoptSession {
                            session_id: sid,
                            profile,
                        },
                        cx,
                    );
                    let _ = self.send(Request::Refresh, cx);
                    self.update_composer(cx);
                }
            }
            Update::DraftFailed {
                draft_id,
                step,
                session_id,
                message,
            } => {
                if self.update_draft_send(&draft_id, |draft| {
                    if let Some(sid) = session_id {
                        let has_attachments = !draft.attachments.is_empty();
                        if matches!(draft.phase, hermes_core::design::DraftPhase::Creating) {
                            draft.apply(hermes_core::design::DraftEvent::SessionCreated {
                                session_id: sid,
                                has_attachments,
                            });
                        }
                        if matches!(step, hermes_core::design::DraftSendStep::Submit)
                            && matches!(
                                draft.phase,
                                hermes_core::design::DraftPhase::Uploading { .. }
                            )
                        {
                            draft.apply(hermes_core::design::DraftEvent::AttachmentsUploaded);
                        }
                    }
                    draft.apply(hermes_core::design::DraftEvent::StepFailed { message });
                }) {
                    self.notice = hermes_core::design::draft_failed_notice();
                    self.update_composer(cx);
                }
            }
            Update::Settings { id, result } => {
                self.settings.update(cx, |settings, cx| {
                    settings.received(id, result.map(|data| *data), cx)
                });
            }
            Update::Gateways(gateways) => {
                let selected = self.pending_kanban_tap.as_ref()
                    .map(|(p, _)| p.target.gateway.clone())
                    .filter(|id| gateways.iter().any(|g| g.id == *id && !g.paused))
                    .or_else(|| gateways.iter().find(|g| g.is_active).or(gateways.first()).map(|g| g.id.clone()));
                self.gateways = gateways;
                self.gateways_loaded = true;
                if let Some(id) = selected {
                    self.connect_gateway(id, false, cx);
                } else {
                    self.notice = "No gateways saved. Add a gateway in Settings.".into();
                }
                self.sync_settings(cx);
            }
            Update::ReservedPreviewPorts(ports) => {
                self.reserved_preview_ports = ports;
                self.sync_workspace(cx);
            }
            Update::P2pForwardPolicy { gateway, policy } => {
                match policy {
                    Some(policy) => {
                        self.p2p_forward_policies.insert(gateway, policy);
                    }
                    None => {
                        self.p2p_forward_policies.remove(&gateway);
                    }
                }
                cx.notify();
            }
            Update::Connection(id, status) => {
                // Reads wait for a connected gateway, and stop without one.
                self.background_timer.dirty = true;
                let paused = self.is_gateway_paused(&id);
                let was_gw_connected = matches!(self.statuses.get(&id), Some(ConnectionStatus::Connected));
                self.statuses.insert(
                    id.clone(),
                    if paused {
                        ConnectionStatus::Disconnected
                    } else {
                        status.clone()
                    },
                );
                if paused {
                    self.p2p_forward_policies.remove(&id);
                    self.on_kanban_gateway_inactive(&id, cx);
                    self.workspace.update(cx, |w, cx| w.invalidate_gateway_preview_forwards(&id, cx));
                    if self.gateway.as_ref() == Some(&id) {
                        self.connected = false;
                        self.cancel_project_reads();
                        self.busy = false;
                        self.notice = "Gateway is paused.".into();
                        self.update_composer(cx);
                    }
                    self.sync_workspace(cx);
                    cx.notify();
                    return;
                }
                if !matches!(status, ConnectionStatus::Connected) {
                    self.p2p_forward_policies.remove(&id);
                    self.on_kanban_gateway_inactive(&id, cx);
                    self.workspace.update(cx, |w, cx| w.invalidate_gateway_preview_forwards(&id, cx));
                }
                if let ConnectionStatus::Failed { message } = &status {
                    self.gateway_lost(&id, message, cx);
                }
                if self.gateway.as_ref() != Some(&id) {
                    if !was_gw_connected && matches!(status, ConnectionStatus::Connected) {
                        self.on_kanban_gateway_connected(&id, cx);
                    }
                    cx.notify();
                    return;
                }
                let was_connected = self.connected;
                match status {
                    ConnectionStatus::Connected => {
                        self.connected = true;
                        if !self.busy {
                            self.notice.clear();
                            if !was_connected {
                                self.on_kanban_gateway_connected(&id, cx);
                                self.sync_soon(id, cx);
                            }
                        }
                    }
                    ConnectionStatus::Connecting => {
                        self.connected = false;
                        self.cancel_project_reads();
                    }
                    ConnectionStatus::Reconnecting { .. } => {
                        self.connected = false;
                        self.cancel_project_reads();
                        self.notice = "Reconnecting…".into();
                    }
                    ConnectionStatus::Failed { message } => {
                        self.connected = false;
                        self.cancel_project_reads();
                        if !self.abort_active_chat_turn(&message, false, cx) {
                            self.notice = message;
                        }
                    }
                    ConnectionStatus::Disconnected => {
                        self.connected = false;
                        self.cancel_project_reads();
                        if self.is_gateway_signed_out(&id) {
                            self.busy = false;
                            self.drop_opening(cx);
                            self.notice = "Signed out. Sign in to connect.".into();
                        } else {
                            self.notice = "Disconnected".into();
                        }
                    }
                }
                self.sync_workspace(cx);
            }
            Update::Connected { gateway, fresh } => {
                if self.is_gateway_paused(&gateway) {
                    return;
                }
                if fresh {
                    // A new connection follows none of the chats held from the old one: resolve
                    // any pending submissions so none are orphaned, while keeping retained drafts.
                    self.resolve_parked_gateway_disconnect(
                        &gateway,
                        "Reconnected to gateway",
                        true,
                        cx,
                    );
                    if self.session.is_some() && self.chat.gateway == gateway {
                        self.abort_active_chat_turn("Reconnected to gateway", false, cx);
                    }
                }
                if self.gateway.as_ref() == Some(&gateway) {
                    self.connected = true;
                    self.notice = "Loading sessions…".into();
                    self.sync_settings(cx);
                    if let Some((p, _)) = &mut self.pending_kanban_tap { p.on_connected(&gateway); }
                    self.on_kanban_gateway_connected(&gateway, cx);
                }
            }
            Update::Sidebar {
                gateway, result, ..
            } if self.is_gateway_paused(&gateway) => {
                let _ = result;
                if self.gateway.as_ref() == Some(&gateway) {
                    self.busy = false;
                }
                return;
            }
            Update::Sidebar {
                gateway, result, ..
            } if self.gateway.as_ref() != Some(&gateway) => {
                if let Ok(profiles) = result {
                    self.sidebars.insert(gateway, profiles);
                }
                return;
            }
            Update::Sidebar {
                gateway,
                manual,
                result,
            } => {
                // A chat on its way keeps its copy and line until it lands (§3o.B).
                if self.opening_events.is_none() {
                    self.busy = false;
                }
                if self
                    .pending_show
                    .as_ref()
                    .is_some_and(|(key, _)| key.0 == gateway)
                    && let Some((key, profile)) = self.pending_show.take()
                {
                    self.focus_chat(key, profile, cx);
                }
                match result {
                    Ok(profiles) => {
                        self.keep_lists(&gateway, &profiles, cx);
                        self.profiles = profiles;
                        self.reapply_pin_writes();
                        self.notice.clear();
                        // A project's own chats go stale with the sidebar: open ones read again.
                        self.projects_moved(cx);
                        // Project trees list session ids, so they go stale with the sidebar.
                        if self.projects_requested
                            || self.workspace_open
                            || self.tab == Tab::Projects
                        {
                            self.request_projects(cx);
                        }
                        if self.tab == Tab::Archived && self.archived.is_none() {
                            self.request_archived(cx);
                        }
                        // Mentions need the roster in every tab.
                        if self.bots.is_none() {
                            self.request_bots(cx);
                        }
                        if self.bots_sheet_open {
                            self.request_groups(cx);
                        }
                        if self.tab == Tab::Messaging && self.topic_names.is_empty() {
                            self.request_topic_names(cx);
                        }
                    }
                    Err(error) => {
                        if manual || !self.connected || self.profiles.is_empty() {
                            self.notice = error;
                        }
                    }
                }
                self.sync_settings(cx);
            }
            Update::Opened(gateway, snapshot) => {
                if self.is_gateway_paused(&gateway) {
                    self.deferred_share_landing = None;
                    if self.opening.as_ref().is_some_and(|o| o.key.0 == gateway) {
                        self.drop_opening(cx);
                        self.busy = false;
                        if let Some(events) = self.opening_events.take() {
                            self.replay_open_events(events, cx);
                        }
                    }
                    return;
                }
                self.leave_active_draft(cx);
                self.show(gateway, *snapshot, cx);
            }
            Update::Event(gateway, id, event) => {
                if self.is_gateway_paused(&gateway) {
                    return;
                }
                let key = (gateway, id);
                // While a chat is opening, hold what is not already set aside: it may be for
                // the one on its way, or for the shown one about to be reloaded.
                if let Some(events) = &mut self.opening_events
                    && !self.live.contains_key(&key)
                {
                    events.push((key, event));
                } else {
                    self.with_chat(&key, cx, |this, cx| this.apply_event(event, cx));
                }
            }
            Update::Commands(gateway, commands) if self.gateway.as_ref() == Some(&gateway) => {
                self.commands = commands
            }
            Update::SlashFinished(result) => self.apply_slash(result, window, cx),
            Update::PromptReady { attempt, notes } => {
                if let Some((text, attachments)) = self
                    .chat
                    .submit
                    .pending_for_prompt_ready(attempt)
                    .map(|p| (p.draft.text.clone(), p.draft.attachments.clone()))
                {
                    let row = self.push_user(text, &attachments);
                    self.chat.submit.on_prompt_ready(attempt, row, notes);
                    self.notice = "Sending…".into();
                } else {
                    return;
                }
            }
            Update::Media(key, result) => {
                let media = match result {
                    Ok(preview) => crate::media::Media::Ready(preview),
                    Err(error) => {
                        eprintln!("Could not show {key:?}: {error}");
                        crate::media::Media::Failed
                    }
                };
                crate::media::set(cx, key, media);
                // A picture changes its row's height.
                self.chat.transcript.list.remeasure();
                for chat in self.live.values() {
                    chat.transcript.list.remeasure();
                }
            }
            Update::Downloaded(result) => {
                self.notice = match result {
                    Ok(()) => "File saved.".into(),
                    Err(error) => error,
                };
            }
            Update::Submitted { attempt, result } => {
                let current = self.current_chat_draft(cx);
                if let Some(outcome) = self.chat.submit.on_submitted(attempt, result, &current) {
                    self.apply_submitted_outcome(outcome, cx);
                } else {
                    return;
                }
            }
            Update::ApprovalAnswered { row, target, choice, result } => {
                if self.chat.transcript.approval_target(row).as_ref() == Some(&target)
                    && self.chat.prompt_in_flight == Some(row)
                {
                    self.chat.prompt_in_flight = None;
                }
                self.chat.transcript.answer_approval(row, &target, choice, result);
                self.sync_chat_waiting();
            }
            Update::ClarifyAnswered {
                row,
                answer,
                result,
            } if self.chat.prompt_in_flight == Some(row) => {
                self.chat.prompt_in_flight = None;
                self.chat.transcript.clarify_answered(row, answer, result);
                self.sync_chat_waiting();
            }
            Update::SecureAnswered { row, result } if self.chat.prompt_in_flight == Some(row) => {
                self.chat.prompt_in_flight = None;
                self.chat.transcript.secure_answered(row, result);
                self.sync_chat_waiting();
            }
            Update::Stopped(result) => {
                if self.chat.stop_in_flight.take() == Some(self.chat.turn) {
                    match result {
                        Ok(()) => {
                            self.chat.submit.on_stopped();
                            self.chat.set_streaming(false);
                            // The thread keeps it: what was running is marked stopped, and a
                            // "Stopped" notice ends the turn.
                            self.chat.transcript.stop_turn();
                        }
                        Err(error) => self.notice = error,
                    }
                }
            }
            Update::Edited { id, edit, result } => self.edited(id, edit, result, cx),
            Update::Projects(gateway, trees) if self.gateway.as_ref() == Some(&gateway) => {
                self.projects.extend(trees);
                // An open project not read yet (or stale) reads its own chats; a sync already
                // re-read the ones shown (`projects_moved`).
                self.show_projects(cx);
                // A rename, a folder taken out, an archive or a move re-roots the rail.
                self.sync_workspace(cx);
            }
            Update::ProjectFoldersChanged {
                gateway,
                profile,
                project,
            } if self.gateway.as_ref() == Some(&gateway) => {
                let key = (profile, project);
                let shown = self.shown_projects().contains(&key);
                let step = hermes_core::project_list_invalidated(self.project_list(&key), shown);
                self.step_project(key, step, cx);
            }
            Update::ProjectSessions {
                gateway,
                profile,
                project,
                generation,
                result,
            } if self.gateway.as_ref() == Some(&gateway) => {
                let key = (profile, project);
                let step = hermes_core::project_list_answered(
                    self.project_list(&key),
                    generation,
                    result.ok(),
                );
                self.step_project(key, step, cx);
            }
            Update::Bots(gateway, result) if self.gateway.as_ref() == Some(&gateway) => {
                self.bots = Some(result);
                self.bots_received(cx);
            }
            Update::Group(gateway, update) => {
                self.group_received(gateway, *update, cx);
            }
            Update::Chat(gateway, id, result) if self.gateway.as_ref() == Some(&gateway) => {
                self.chat_done(id, *result, cx);
            }
            Update::BotModels(gateway, result) if self.gateway.as_ref() == Some(&gateway) => {
                self.bot_models_received(result);
            }
            Update::Routines(gateway, name, result) if self.gateway.as_ref() == Some(&gateway) => {
                self.routines.insert(name, result);
            }
            Update::RoutineDone(result) => {
                self.bot_busy = false;
                if let Err(error) = result {
                    self.notice = error;
                }
            }
            Update::BotDetails(gateway, name, result)
                if self.gateway.as_ref() == Some(&gateway) =>
            {
                self.bot_details(name, result, cx);
            }
            Update::BotDone(result) => {
                self.bot_busy = false;
                let deleted = self.deleting_bot.take();
                match result {
                    Ok((_, Some(question))) => {
                        if let Some(form) = &mut self.bot_form {
                            form.confirm = Some(question);
                        }
                    }
                    Ok((notice, None)) => {
                        self.bot_form = None;
                        if let Some(name) = &deleted {
                            let mut cancels = Vec::new();
                            for chat in self.live.values_mut() {
                                if Some(&chat.gateway) == self.gateway.as_ref()
                                    && &chat.profile == name
                                    && let Some(attempt) = chat.submit.take_cancel_attempt()
                                {
                                    cancels.push((chat.gateway.clone(), chat.id.clone(), attempt));
                                }
                            }
                            self.live.retain(|_, chat| {
                                Some(&chat.gateway) != self.gateway.as_ref()
                                    || &chat.profile != name
                            });
                            if let Some(gateway) = self.gateway.as_deref() {
                                for (id, attempt) in
                                    self.detached_submits.remove_profile(gateway, name)
                                {
                                    cancels.push((gateway.to_owned(), id, attempt));
                                }
                            }
                            for (gateway, id, attempt) in cancels {
                                self.send(
                                    Request::CancelSend {
                                        gateway,
                                        id,
                                        attempt,
                                    },
                                    cx,
                                );
                            }
                            let live = &self.live;
                            let shown = self.session.is_some().then(|| self.chat.key());
                            self.badge.retain_sessions(|key| {
                                live.contains_key(key) || shown.as_ref() == Some(key)
                            });
                            self.tabs.retain(|tab| {
                                live.contains_key(tab) || shown.as_ref() == Some(tab)
                            });
                        }
                        if deleted.is_some()
                            && self.session.as_ref().map(|(_, profile)| profile) == deleted.as_ref()
                        {
                            self.close_chat(cx);
                        }
                        if !notice.is_empty() {
                            self.notice = notice.clone();
                            self.carry_notice = Some(notice);
                        }
                    }
                    Err(error) => self.notice = error,
                }
            }
            Update::ProjectEdited(result) => {
                self.project_busy = false;
                match result {
                    Ok(notice) => {
                        self.project_form = None;
                        self.notice = notice;
                    }
                    Err(error) => self.notice = error,
                }
            }
            Update::Archived(gateway, result) if self.gateway.as_ref() == Some(&gateway) => {
                self.archived = Some(result);
            }
            Update::TopicNames(gateway, names) if self.gateway.as_ref() == Some(&gateway) => {
                self.topic_names = names;
            }
            Update::TopicRenamed {
                gateway,
                profile,
                name,
                result,
            } => match result {
                Ok(names) => {
                    if self.gateway.as_ref() == Some(&gateway) {
                        self.topic_names.insert(profile, names);
                    }
                    self.notice = if name.is_empty() {
                        "Cleared the topic's name in Hermes.".into()
                    } else {
                        format!("Saved “{name}” in Hermes.")
                    };
                }
                Err(error) => self.notice = error,
            },
            Update::KanbanProbed { gateway, generation, result } => {
                self.handle_kanban_probed(gateway, generation, result, cx);
                return;
            }
            Update::KanbanBoard { gateway, board, generation, result } => {
                self.handle_kanban_board(gateway, board, generation, result, cx);
                return;
            }
            Update::KanbanTask { gateway, task_id, generation, result } => {
                self.handle_kanban_task(gateway, task_id, generation, result, cx);
                return;
            }
            Update::KanbanWritten { request, result } => {
                self.handle_kanban_written(*request, result, window, cx);
                return;
            }
            Update::KanbanNeedsYou { gateway, generation, result } => {
                self.handle_kanban_needs(gateway, generation, result, cx);
                return;
            }
            Update::Failed(error) => {
                // A chat read over its kept copy keeps the copy, with the reason and Retry
                // (§3o.B); so does a bot's chat with nothing kept, as its tap switched to it.
                // Any other chat with nothing kept gives the chat shown before back, as it did.
                // One that failed before keeps its own reason; one no longer awaited goes.
                let busy = self.busy;
                // Words typed or picks made for it while it loaded wait for Retry too (§3o.C).
                let typed = !self.composer.read(cx).content.is_empty();
                let reading = self
                    .opening
                    .take()
                    .filter(|opening| busy || opening.failed.is_some());
                let in_flight = reading.as_ref().is_some_and(|opening| opening.failed.is_none());
                let mut gone = None;
                self.opening = reading.and_then(|mut opening| {
                    let kept = opening.preview.is_some() || opening.in_place;
                    let input = opening.lent
                        && (typed || !hermes_core::design::held_picks_is_empty(opening.held.clone()));
                    let keep = opening.failed.is_some()
                        || (!error.is_empty()
                            && opening.reopen.as_ref().is_some_and(|reopen| {
                                crate::chat_open::keeps_failed_open(
                                    reopen,
                                    &HistoryView::of(kept, false, Some(&error)),
                                    input,
                                )
                            }));
                    if opening.failed.is_none() {
                        opening.failed = Some(error.clone());
                    }
                    if keep {
                        Some(opening)
                    } else {
                        gone = Some(opening);
                        None
                    }
                });
                if let Some(opening) = gone {
                    // The composer goes back to the chat shown before.
                    self.opening = Some(opening);
                    self.drop_opening(cx);
                }
                let said_over_copy = in_flight && self.opening.is_some();
                self.pending_show = None;
                self.pending_split = None;
                self.deferred_share_landing = None;
                self.editing = false;
                self.busy = false;
                if let Some(events) = self.opening_events.take() {
                    self.replay_open_events(events, cx);
                }
                if said_over_copy {
                    self.notice.clear();
                } else if !error.is_empty() {
                    self.notice = error;
                    if self.pending_kanban_tap.as_ref().is_some_and(|(p, _)| {
                        p.connect_requested
                            && self.gateway.as_deref() == Some(p.target.gateway.as_str())
                            && !self.connected
                    }) {
                        self.pending_kanban_tap = None;
                        self.notice = crate::kanban_model::KANBAN_TASK_UNAVAILABLE.into();
                    }
                }
            }
            _ => return,
        }
        self.update_composer(cx);
    }

    fn show(&mut self, gateway: String, snapshot: SessionSnapshot, cx: &mut Context<Self>) {
        let key = (gateway.clone(), snapshot.session_id.clone());
        // The shown chat read again while the composer was lent to another: it gets it back.
        if self.composer_lent() && self.shows(&key) {
            self.drop_opening(cx);
        }
        // What was picked while the chat on its way loaded (§3o.C), or while the shown chat was
        // read again in place: a bot's chat may land under another id than the one on screen.
        let lent = self.composer_lent();
        let elsewhere = self.session.is_some() && !self.shows(&key);
        let mut picked = self
            .opening
            .as_ref()
            .filter(|opening| opening.lent || (elsewhere && opening.key == self.chat.key()))
            .map(|opening| {
                let profile = opening.reopen.as_ref().map(|reopen| reopen.profile().to_owned());
                (opening.key.clone(), profile, opening.held.clone())
            });
        if !lent && let Some((_, _, held)) = &mut picked {
            *held = std::mem::take(&mut self.chat.held);
        }
        // Reloading the shown chat keeps its composer; any other takes its own place, with the
        // words and files it was set aside with, or the words typed while it loaded.
        let opening = !self.shows(&key);
        if opening {
            let held = self.live.remove(&key);
            self.park(cx);
            let mut chat = held.unwrap_or_else(|| {
                let mut chat = Chat::default();
                if let Some(submit) = self.detached_submits.take(&key) {
                    chat.submit = submit;
                }
                chat
            });
            let draft = std::mem::take(&mut chat.draft);
            let typed = if lent { self.composer.read(cx).content.clone() } else { String::new() };
            let words = crate::chat_open::lent_words(typed, draft);
            if words != self.composer.read(cx).content {
                self.composer
                    .update(cx, |input, cx| input.restore_draft(words, cx));
            }
            self.chat = chat;
        }
        self.chat.gateway = gateway;
        self.chat.id = snapshot.session_id.clone();
        self.chat.stored_id = snapshot.stored_session_id.clone();
        // Read from the gateway again: what it runs may have changed unseen.
        self.chat.background.reopened();
        self.background_timer.dirty = true;
        self.chat.profile = snapshot.profile.clone();
        // The picks go with it only when it is the same gateway and profile (core
        // `held_picks_carry`); one whose profile was not known goes only to its own chat.
        if let Some(((from_gateway, from_id), from_profile, held)) = picked {
            let from_profile = from_profile
                .or_else(|| (from_id == key.1).then(|| self.chat.profile.clone()))
                .unwrap_or_default();
            let into = std::mem::take(&mut self.chat.held);
            self.chat.held = hermes_core::design::held_picks_carry(
                held,
                into,
                from_gateway,
                from_profile,
                key.0.clone(),
                self.chat.profile.clone(),
            );
        }
        self.chat.cwd = snapshot.info.cwd;
        // An older gateway does not always report the model on resume; the sidebar row has it.
        self.chat.model = snapshot.info.model.or_else(|| self.row_model(&key.1));
        self.chat.provider = snapshot.info.provider;
        self.apply_picks(snapshot.info.reasoning_effort, snapshot.info.fast);
        self.chat.models = None;
        self.chat.pending = snapshot.pending;
        self.chat.todos.clear();
        self.chat.status = None;
        self.chat.title = snapshot
            .info
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Chat".into());
        self.chat.set_streaming(snapshot.running);
        if opening {
            // Opened mid-turn (or between turns): the header shows its ring as it is.
            self.chat.ring_flip = None;
        }
        // Preserve retained drafts across same-chat reloads, ReplayGap recovery, and reconnects.
        // If a send was still tracked when this snapshot landed, resolve and cancel it cleanly.
        let reload_loss = self.chat.submit.on_snapshot_reload();
        if let Some(outcome) = &reload_loss {
            self.send(
                Request::CancelSend {
                    gateway: key.0.clone(),
                    id: key.1.clone(),
                    attempt: outcome.cancel_attempt,
                },
                cx,
            );
        }
        self.chat.prompt_in_flight = None;
        self.chat.stop_in_flight = None;
        self.chat.model_confirmation = None;
        self.chat.unread = false;
        self.chat.stale = false;
        self.keep_messages(&key.0, &key.1, &snapshot.messages, cx);
        self.previewed = self
            .opening
            .as_ref()
            .filter(|opening| opening.key == key && (opening.preview.is_some() || opening.in_place))
            .map(|opening| opening.key.1.clone());
        self.chat.transcript.load(snapshot.messages.clone());
        self.chat.preview_artifacts = crate::preview_model::preview_artifacts_from_messages(
            &snapshot.messages,
            self.chat.cwd.as_deref(),
        );
        self.chat.fresh_preview_chips.clear();
        self.chat.active_tool_args.clear();
        if let Some(outcome) = &reload_loss {
            self.chat
                .transcript
                .push_notice(outcome.warning.clone(), hermes_core::design::NoticeLevel::Warning);
        }
        // The history replaced the rows, cards included, and the core gives a card only once:
        // the ones the gateway still lists come back from the snapshot.
        let open_prompts = snapshot.open_prompts;
        self.session = Some((snapshot.session_id, snapshot.profile));
        self.sync_chat_waiting();
        self.add_tab(key.clone());
        if self.split.as_ref().is_some_and(|split| split.key == key) {
            self.split = None;
        }
        if let Some(beside) = self.pending_split.take()
            && beside != key
        {
            self.split = Some(tabs::Split {
                key: beside,
                left: true,
            });
        }
        self.notice = self
            .carry_notice
            .take()
            .or_else(|| reload_loss.map(|outcome| outcome.warning))
            .unwrap_or_default();
        self.busy = false;
        if let Some(share) = self.deferred_share_landing.take() {
            self.land_share_in_active_composer(share, cx);
        }
        self.opening = None;
        // A chat takes the main area back from an open group chat.
        self.after_switch(cx);
        // Says which model answers, and fills the picker before it is opened.
        self.compose(crate::composing::ComposeWork::Models, cx);
        // What was picked while it loaded goes now, before Send comes back (§3o.C).
        self.apply_held(cx);
        if !self.is_gateway_paused(&key.0) {
            for event in open_prompts {
                self.apply_event(event, cx);
            }
        }
        if let Some(events) = self.opening_events.take() {
            self.replay_open_events(events, cx);
        }
    }

    /// The line over a kept copy while it is read again (`chat_open`): new messages loading, or
    /// why they could not be read, with Retry.
    fn history_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pill = || {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .py(px(6.))
                .max_w(px(theme::CONTENT_WIDTH))
                .rounded_full()
                .border_1()
                .border_color(theme::border())
                .bg(theme::surface_alt())
                .shadow_md()
                .text_size(px(12.))
                .line_height(px(16.))
        };
        match self.history_view() {
            HistoryView::LoadingNew => Some(
                pill()
                    .debug_selector(|| "chat-loading-new".into())
                    .text_color(theme::muted())
                    .child(theme::busy_ring(12.))
                    .child(crate::chat_open::LOADING_NEW)
                    .into_any_element(),
            ),
            // A bot's chat with nothing kept stays too, under the same words (§3o.B round 2).
            HistoryView::LoadNewFailed(reason) | HistoryView::Failed(reason) => {
                let can_retry = self.connected && self.can_switch();
                Some(
                    pill()
                        .debug_selector(|| "chat-load-new-failed".into())
                        .text_color(theme::text())
                        .child(theme::icon("octagon-alert", 14., theme::danger()))
                        .child(div().flex_none().child(crate::chat_open::LOAD_NEW_FAILED))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::muted())
                                .child(reason),
                        )
                        .child(
                            div()
                                .id("chat-load-new-retry")
                                .role(gpui::Role::Button)
                                .aria_label("Retry")
                                .flex_none()
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(8.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if can_retry { theme::text() } else { theme::muted() })
                                .when(can_retry, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|button| button.bg(theme::hover()))
                                        .on_click(cx.listener(|this, _, _, cx| this.retry_open(cx)))
                                })
                                .child("Retry"),
                        )
                        .into_any_element(),
                )
            }
            _ => None,
        }
    }

    fn replay_open_events(&mut self, events: Vec<(Key, SessionEvent)>, cx: &mut Context<Self>) {
        for (key, event) in events {
            if !self.is_gateway_paused(&key.0) {
                self.with_chat(&key, cx, |this, cx| this.apply_event(event, cx));
            }
        }
    }

    /// Re-reads a gateway's lists once a burst of change events settles.
    fn sync_soon(&mut self, gateway: String, cx: &mut Context<Self>) {
        if !self.syncing.insert(gateway.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(
                    hermes_core::live_sync::CHANGE_EVENT_DEBOUNCE_MS,
                ))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.send(Request::Sync(gateway), cx);
            });
        })
        .detach();
    }

    fn header_status_visible(&self) -> bool {
        if self.groups.open.is_some() || self.background {
            return false;
        }
        let main_busy = self.session.is_some() && self.chat.streaming;
        let split_busy = self
            .split
            .as_ref()
            .and_then(|split| self.live.get(&split.key))
            .is_some_and(|chat| chat.streaming);
        main_busy || split_busy
    }

    fn sync_header_tick(&mut self, cx: &mut Context<Self>) {
        if !self.header_status_visible() {
            self.header_status_tick = None;
            return;
        }
        if self.header_status_tick.is_some() {
            return;
        }
        self.header_status_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        if !this.header_status_visible() {
                            this.header_status_tick = None;
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// Flushes any throttled >4 KiB streaming Markdown tail once the throttle window elapses,
    /// so a raw tail never lingers if the model pauses mid-reply.
    fn schedule_reparse_flush(&mut self, cx: &mut Context<Self>) {
        if self.reparse_flush.is_some() {
            return;
        }
        self.reparse_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::transcript::STREAM_REPARSE_INTERVAL)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.reparse_flush = None;
                let mut changed = this.chat.transcript.flush_throttled_reply();
                for chat in this.live.values_mut() {
                    if chat.transcript.flush_throttled_reply() {
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        }));
    }

    fn apply_event(&mut self, event: SessionEvent, cx: &mut Context<Self>) {
        // Read before the event is taken apart; said only if it adds a request.
        let failure = crate::chat_view::failure_card(&event);
        let alert = self.alert_text(&event);
        if self.chat.background.on_event(&event, Instant::now()) {
            self.background_timer.dirty = true;
        }
        match event {
            SessionEvent::Reasoning { channel, text } => {
                self.chat.set_streaming(true);
                self.chat.transcript.append_reasoning(&channel, text);
            }
            SessionEvent::ToolGenerating { name } => {
                self.chat.status = Some(if name.is_empty() {
                    "Preparing a tool call…".into()
                } else {
                    format!("Preparing {name}…")
                });
            }
            SessionEvent::Status { text, .. } => {
                self.chat.status = (!text.is_empty()).then_some(text);
            }
            SessionEvent::TodoUpdated { todos } => self.chat.todos = todos,
            SessionEvent::Notice { text, level } => self
                .chat
                .transcript
                .push_notice(text, hermes_core::design::notice_level(level)),
            SessionEvent::MessageStart { .. } => {
                self.chat.status = None;
                self.chat.turn = self.chat.turn.wrapping_add(1);
                self.chat.set_streaming(true);
                self.chat.transcript.start_stream();
                self.notice.clear();
            }
            SessionEvent::MessageDelta { text } => {
                self.chat.set_streaming(true);
                if self.chat.transcript.append_text(text) {
                    self.schedule_reparse_flush(cx);
                }
            }
            SessionEvent::MessageInterim {
                text,
                already_streamed,
            } => {
                self.chat.transcript.finish_segment(text, already_streamed);
            }
            SessionEvent::MessageComplete {
                text,
                reasoning,
                ..
            } => {
                // A provider that sends its reasoning only at the end.
                if let Some(reasoning) = reasoning
                    && !self.chat.transcript.has_thought()
                {
                    self.chat
                        .transcript
                        .append_reasoning("available", reasoning);
                }
                self.chat.status = None;
                self.chat.transcript.finish_completion(text, failure.is_some());
                self.chat.set_streaming(false);
                // A turn's error stays in the thread where it happened.
                if let Some(card) = failure {
                    self.chat.transcript.push_failure(card);
                }
            }
            SessionEvent::ToolStart {
                tool_id,
                name,
                arguments,
                context,
                preview,
            } => {
                self.chat.status = None;
                self.chat.set_streaming(true);
                self.notice.clear();
                if !tool_id.is_empty()
                    && let Some(path_args) =
                        crate::preview_model::extract_tool_path_args(&arguments)
                {
                    self.chat
                        .active_tool_args
                        .insert(tool_id.clone(), path_args);
                }
                self.chat
                    .transcript
                    .start_tool(tool_id, name, arguments, context, preview);
            }
            SessionEvent::ToolProgress {
                tool_id,
                name,
                message,
                percent,
            } => {
                self.chat
                    .transcript
                    .progress_tool(&tool_id, &name, message, percent);
            }
            SessionEvent::ToolComplete {
                tool_id,
                name,
                output,
                summary,
                duration_s,
                inline_diff,
                ..
            } => {
                let args = self.chat.active_tool_args.remove(&tool_id);
                let prev_ids: HashSet<String> = self
                    .chat
                    .preview_artifacts
                    .iter()
                    .map(|c| c.id.clone())
                    .collect();
                crate::preview_model::merge_tool_preview_artifacts(
                    &mut self.chat.preview_artifacts,
                    &name,
                    args.as_deref(),
                    &output,
                    self.chat.cwd.as_deref(),
                );
                for chip in &self.chat.preview_artifacts {
                    if !prev_ids.contains(&chip.id) {
                        self.chat.fresh_preview_chips.insert(chip.id.clone());
                    }
                }
                self.chat.transcript.complete_tool(
                    tool_id,
                    name,
                    output,
                    summary,
                    duration_s,
                    inline_diff,
                );
                if !self.background {
                    self.workspace
                        .update(cx, |panel, cx| panel.reconcile_preview_watch(cx));
                }
            }
            SessionEvent::ModelConfirmationRequired {
                model,
                provider,
                message,
            } => {
                self.chat.model_confirmation = Some((
                    model,
                    provider,
                    message.unwrap_or_else(|| {
                        "The gateway requires confirmation for this model.".into()
                    }),
                ));
            }
            SessionEvent::Title { title } => self.chat.title = title,
            SessionEvent::SideTaskComplete {
                kind,
                question,
                text,
                ..
            } => self
                .chat
                .transcript
                .push_side_answer(&kind, question.unwrap_or_default(), text),
            SessionEvent::QueueUpdated { mut pending } => {
                pending.retain(|row| row.status != "terminal");
                for id in crate::chat_view::deferred_prompts(
                    self.chat.submit.sending,
                    &self.chat.pending,
                    &pending,
                ) {
                    self.chat.transcript.defer_prompt(id);
                }
                self.chat.pending = pending;
            }
            // Another app sent it.
            SessionEvent::OtherClientPrompt { admission_id, text } => {
                self.chat.transcript.peer_prompt(&admission_id, text);
            }
            SessionEvent::Info { info } => {
                if info.model.is_some() {
                    self.chat.model = info.model;
                }
                if info.provider.is_some() {
                    self.chat.provider = info.provider;
                }
                let effort = info.reasoning_effort.or_else(|| self.chat.effort.clone());
                let fast = info.fast.or(Some(self.chat.fast));
                self.apply_picks(effort, fast);
                if info.cwd.is_some() {
                    self.chat.cwd = info.cwd;
                    self.sync_workspace(cx);
                }
            }
            SessionEvent::Error { message } => self
                .chat
                .transcript
                .push_notice(message, hermes_core::design::NoticeLevel::Error),
            SessionEvent::ReplayGap => {
                // Events were lost: what is shown can no longer be trusted.
                self.handle_pending_connection_loss("Connection replay gap", cx);
                self.chat.submit.sending = false;
                self.chat.set_streaming(false);
                self.chat.transcript.finish_turn(None);
                self.chat.stale = true;
                if !self.background
                    && let Some((id, profile)) = self.session.clone()
                {
                    let gateway = self.chat.gateway.clone();
                    let reopen = crate::chat_open::Reopen::Chat { profile: profile.clone() };
                    self.open(
                        Request::Open {
                            gateway,
                            id,
                            profile,
                        },
                        cx,
                    );
                    // The chat stays as it is, under the line, until it is read again.
                    if self.busy {
                        self.begin_opening_in_place(Some(reopen), cx);
                    }
                }
            }
            SessionEvent::ApprovalRequested { prompt } => {
                let replaced = self.chat.prompt_in_flight
                    .and_then(|row| self.chat.transcript.approval_target(row))
                    .is_some_and(|target| target.id == prompt.prompt_id && target.generation < prompt.execution_generation);
                if self.chat.transcript.add_approval(prompt) {
                    if replaced {
                        self.chat.prompt_in_flight = None;
                    }
                    self.sync_chat_waiting();
                    self.chat.set_streaming(true);
                    if let Some(text) = alert {
                        self.alert(text);
                    }
                }
            }
            SessionEvent::PromptSettled { prompt_id } => {
                self.alert_settled(&prompt_id);
                self.chat.transcript.settle_prompt(&prompt_id);
                self.sync_chat_waiting();
            }
            SessionEvent::ClarifyRequested { prompt } => {
                if let Some(row) = self.chat.transcript.add_clarify(prompt, cx) {
                    self.sync_chat_waiting();
                    if let Some(text) = alert {
                        self.alert(text);
                    }
                    let key = self.chat.key();
                    self.chat.set_streaming(true);
                    if let Some(card) = self.chat.transcript.clarify_mut(row) {
                        card.input_observers = card
                            .inputs()
                            .map(|input| {
                                let key = key.clone();
                                cx.observe(input, move |this, _, cx| {
                                    if this.shows(&key) {
                                        this.chat.transcript.list.remeasure_items(row..row + 1);
                                    }
                                    cx.notify();
                                })
                            })
                            .collect();
                    }
                }
            }
            SessionEvent::SudoRequested { prompt } => {
                if self
                    .chat
                    .transcript
                    .add_secure(secure::Prompt::Sudo(prompt))
                {
                    self.sync_chat_waiting();
                    self.chat.set_streaming(true);
                    if let Some(text) = alert {
                        self.alert(text);
                    }
                }
            }
            SessionEvent::SecretRequested { prompt } => {
                if self
                    .chat
                    .transcript
                    .add_secure(secure::Prompt::Secret(prompt))
                {
                    self.sync_chat_waiting();
                    self.chat.set_streaming(true);
                    if let Some(text) = alert {
                        self.alert(text);
                    }
                }
            }
            SessionEvent::PreviewOpen { url, label } => {
                let reveal = !self.background && self.groups.open.is_none() && !self.kanban.open;
                if let Some(ctx) = self.preview_context_for_chat(&self.chat) {
                    let gateway_id = ctx.gateway.id.clone();
                    if ctx.gateway.is_p2p() {
                        if let Some(reason) = hermes_core::p2p_preview_port_disallowed_reason(
                            &url,
                            self.p2p_forward_policies.get(&gateway_id),
                        ) {
                            self.notice = reason;
                            cx.notify();
                            return;
                        }
                    }
                    let key = ctx.key();
                    let explicit_label = (!label.trim().is_empty()).then_some(label.as_str());
                    if reveal {
                        self.ensure_projects_loaded_for_preview(&gateway_id, cx);
                        self.inspector.open = false;
                        self.workspace_open = true;
                    }
                    self.workspace.update(cx, |panel, cx| {
                        panel.open_preview_for_chat(
                            key,
                            &url,
                            explicit_label,
                            crate::preview_model::PreviewProvenance::Address,
                            ctx,
                            reveal,
                            cx,
                        );
                    });
                    if reveal {
                        self.sync_workspace(cx);
                    }
                }
            }
            SessionEvent::PreviewClose { url } => {
                let key = self.chat.key();
                self.workspace
                    .update(cx, |panel, cx| panel.close_preview_matching(&key, &url, cx));
            }
            SessionEvent::ServerRequestUnsupported { method, .. } => {
                self.notice = format!(
                    "This gateway request needs a desktop feature still being ported ({method})."
                );
            }
            _ => {}
        }
    }

    fn session_row(&self, row: &SessionSummary, cx: &mut Context<Self>) -> AnyElement {
        self.session_row_with(row, None, false, cx)
    }

    /// `detail` goes before the time, as a messaging row names its profile or says "Cron".
    fn session_row_with(
        &self,
        row: &SessionSummary,
        detail: Option<String>,
        in_profile_fold: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.session_id.clone();
        let profile = row.profile.clone();
        let selected = match self.opening() {
            // The row just chosen is marked at once, before its chat has arrived.
            Some(opening) => opening.key.1 == id,
            None => self
                .session
                .as_ref()
                .is_some_and(|(current, route)| current == &id && route == &profile),
        };
        let label = sidebar::row_title(row).to_owned();
        let key = (self.gateway.clone().unwrap_or_default(), id.clone());
        let waiting = self
            .chat_for(&key)
            .map(|chat| chat.transcript.waiting())
            .unwrap_or(0);
        let mark = self.mark(&key).or(if row.running {
            Some(Mark::Running)
        } else if row.unread {
            Some(Mark::Unread)
        } else {
            None
        });
        // The shown chat is clickable too when a group chat or Kanban board covers it.
        let enabled = self.can_switch()
            && (!selected || self.groups.open.is_some() || self.kanban.open)
            && (self.connected || self.live.contains_key(&key));
        let menu = cx.weak_entity();
        let (menu_id, menu_profile) = (id.clone(), profile.clone());
        let (pinned, title) = (row.pinned, label.clone());
        use hermes_core::design::{BotRowStatus, ChatRowMark, chat_row_mark};
        let status = BotRowStatus {
            working: mark == Some(Mark::Running),
            needs_you: mark == Some(Mark::Waiting),
            unread: mark == Some(Mark::Unread),
            error: self
                .chat_for(&key)
                .is_some_and(|chat| chat.transcript.ends_in_error()),
            ..Default::default()
        };
        let row_mark = chat_row_mark(profile.clone(), row.source.clone(), status, in_profile_fold);
        let inline = match row_mark {
            ChatRowMark::Face => {
                let mut spec = self.owner_spec(&key.0, &profile);
                spec.status = status;
                Some(crate::bot_mark::bot_mark(spec, 16.))
            }
            ChatRowMark::Calendar => {
                Some(theme::icon("calendar", 16., theme::muted()).into_any_element())
            }
            ChatRowMark::Mail => {
                Some(theme::icon("mail", 16., theme::muted()).into_any_element())
            }
            ChatRowMark::Plain => None,
        };
        let subtitle = if mark == Some(Mark::Running) {
            "Generating…".to_owned()
        } else {
            row.updated_at
                .map(since)
                .unwrap_or_else(|| "New".to_owned())
        };
        let subtitle = if status.error && !status.working {
            format!("Stopped · {subtitle}")
        } else {
            subtitle
        };
        let subtitle = match detail {
            Some(detail) => format!("{detail} · {subtitle}"),
            None => subtitle,
        };
        // Ended on its platform: a newer session took the chat over.
        let subtitle = if row.ended && mark != Some(Mark::Running) {
            format!("Closed · {subtitle}")
        } else {
            subtitle
        };
        div()
            .id(SharedString::from(format!("session/{profile}/{id}")))
            .relative()
            .px(px(11.))
            .py(px(8.))
            .rounded(px(tokens::ROW_RADIUS))
            .flex()
            .items_center()
            .gap_2()
            .when(selected, |row| row.bg(theme::selected()))
            // Unread: a TEXT dot at the row's leading edge, so titles keep one left edge.
            .when(mark == Some(Mark::Unread), |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(-2.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .child(div().size(px(6.)).rounded_full().bg(theme::text())),
                )
            })
            .on_mouse_down(gpui::MouseButton::Right, move |event, window, cx| {
                let _ = menu.update(cx, |this, cx| {
                    let entries = this.session_menu(&menu_id, &menu_profile, &title, pinned, cx);
                    theme::open_menu(event.position, entries, window, cx);
                });
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(inline)
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .when(
                                selected || matches!(mark, Some(Mark::Waiting | Mark::Unread)),
                                |title| title.font_weight(gpui::FontWeight::MEDIUM),
                            )
                            .child(div().min_w_0().truncate().child(label)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(theme::muted())
                            .child(subtitle),
                    ),
            )
            .when(
                mark == Some(Mark::Running)
                    && matches!(row_mark, ChatRowMark::Calendar | ChatRowMark::Mail),
                |element| element.child(theme::busy_ring(14.)),
            )
            .when(mark == Some(Mark::Waiting), |element| {
                element.child(
                    div()
                        .flex_none()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded_full()
                        .bg(theme::surface_alt())
                        .text_size(px(10.5))
                        .line_height(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(waiting.max(1).to_string()),
                )
            })
            .when(enabled, |element| {
                element
                    .cursor_pointer()
                    .hover(|element| element.bg(theme::hover()))
                    .active(|element| element.bg(theme::selected()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_chat(id.clone(), profile.clone(), cx);
                    }))
            })
            .into_any_element()
    }
}

/// A live chat's state: a replying chat turns the busy ring; one waiting for the owner or with
/// news has a TEXT dot (no hue in mono).
fn mark_dot(mark: Mark) -> AnyElement {
    if mark == Mark::Running {
        return theme::busy_ring(14.);
    }
    div()
        .size(px(7.))
        .flex_none()
        .rounded_full()
        .bg(theme::text())
        .into_any_element()
}

/// When a chat last changed, as its row says it.
fn since(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(seconds);
    match now.saturating_sub(seconds) {
        0..60 => "now".into(),
        age @ 60..3_600 => format!("{} min ago", age / 60),
        age @ 3_600..86_400 => format!("{} h ago", age / 3_600),
        age @ 86_400..172_800 if age < 172_800 => "yesterday".into(),
        age @ ..2_592_000 => format!("{} days ago", age / 86_400),
        age @ ..31_536_000 => format!("{} months ago", age / 2_592_000),
        _ => "over a year ago".into(),
    }
}

fn item(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_selected(selected)
        .px_2()
        .py(px(4.))
        .rounded(px(6.))
        .truncate()
        .when(selected, |item| item.bg(theme::selected()))
        .when(enabled, |item| {
            item.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|item| item.bg(theme::hover()))
                .active(|item| item.bg(theme::selected()))
        })
        .when(!enabled, |item| item.aria_description("Disabled"))
        .when(!enabled && !selected, |item| {
            item.text_color(theme::faint())
        })
        .child(label)
}

fn scroll_edges(handle: &gpui::ScrollHandle) -> [bool; 2] {
    crate::row_scroll::edges(-f32::from(handle.offset().x), handle.max_offset().x.into())
}

fn scroll_fades(scroll: &gpui::ScrollHandle, surface: gpui::Rgba) -> impl IntoElement {
    let handle = scroll.clone();
    let before = scroll_edges(scroll);
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let [left, right] = scroll_edges(&handle);
            // The first layout or a resize can change which page buttons are needed.
            if [left, right] != before {
                window.request_animation_frame();
            }
            let clear = gpui::Rgba { a: 0., ..surface };
            let width = px(14.).min(bounds.size.width / 2.);
            for (more, x, angle) in [
                (left, bounds.left(), 90.),
                (right, bounds.right() - width, 270.),
            ] {
                if more {
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(gpui::point(x, bounds.top()), gpui::size(width, bounds.size.height)),
                        gpui::linear_gradient(
                            angle,
                            gpui::linear_color_stop(surface, 0.),
                            gpui::linear_color_stop(clear, 1.),
                        ),
                    ));
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Keep the pickers inside the inset between Attach and the fixed actions. Read the
/// scroll bounds at paint time so resizing and scrolling both update the fades.
fn composer_pickers(
    scroll: &gpui::ScrollHandle,
    model: AnyElement,
    effort: AnyElement,
) -> impl IntoElement {
    div()
        .relative()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .id("composer-pickers")
                .flex()
                .items_center()
                .gap_2()
                .overflow_x_scroll()
                .track_scroll(scroll)
                .child(model)
                .child(effort),
        )
        .child(scroll_fades(scroll, theme::surface()))
}

/// The composer: a SURFACE pill with a hairline BORDER and a soft shadow. Focused, an
/// ACCENT_LINE line and a soft ACCENT_SOFT ring ease in over `QUICK`. They are drawn on layers
/// over the pill, so the pill and its buttons keep one element ID path, focused or not, and
/// their own animations never start over when focus moves.
fn composer_pill(
    focused: bool,
    staged: Option<AnyElement>,
    input: impl IntoElement,
    actions: impl IntoElement,
) -> AnyElement {
    let dark = theme::is_dark();
    let shadow = tokens::composer_shadow(dark);
    let mut drop = gpui::black();
    drop.a = shadow.opacity;
    let mut lip = gpui::white();
    lip.a = if dark { 0.04 } else { 0. };
    let focus = focused.then(|| {
        let duration = if theme::reduce_motion() {
            crate::motion::reduced(theme::QUICK)
        } else {
            theme::QUICK
        };
        // Borders only, nothing filled: the line over the pill's own border, the ring outside.
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(tokens::COMPOSER_RADIUS))
                    .border_1()
                    .border_color(theme::accent_line()),
            )
            .child(
                div()
                    .absolute()
                    .inset(px(-tokens::HALO_WIDTH))
                    .rounded(px(tokens::COMPOSER_RADIUS + tokens::HALO_WIDTH))
                    .border(px(tokens::HALO_WIDTH))
                    .border_color(theme::accent_soft()),
            )
            .with_animation(
                "composer-focus",
                Animation::new(Duration::from_millis(duration)).with_easing(theme::smooth()),
                |layers, lit| layers.opacity(lit),
            )
    });
    div()
        .relative()
        .debug_selector(|| "composer-surface".into())
        .occlude()
        .pl(px(14.))
        .pr(px(8.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(tokens::COMPOSER_RADIUS))
        .border_1()
        .border_color(theme::border())
        .bg(theme::surface())
        .shadow(vec![
            gpui::BoxShadow {
                color: drop,
                offset: gpui::point(px(0.), px(shadow.y)),
                blur_radius: px(shadow.blur),
                spread_radius: px(0.),
                inset: false,
            },
            gpui::BoxShadow {
                color: lip,
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
        ])
        .children(staged)
        .child(input)
        .child(actions)
        .children(focus)
        .into_any_element()
}

/// A file staged in the composer (README §2 "Over the composer"): a SURFACE_ALT r10 chip with a
/// 30 tile (the picture when it is drawn already), the name and its stage, and ×.
fn staged_chip(
    index: usize,
    path: &std::path::Path,
    picture: Option<gpui::ImageSource>,
    remove: Option<impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static>,
) -> gpui::Stateful<gpui::Div> {
    let removable = remove.is_some();
    let name = attachments::name(path);
    let kind = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_uppercase)
        .unwrap_or_else(|| "File".into());
    div()
        .id(("staged-file", index))
        .max_w(px(230.))
        .pl(px(4.))
        .pr(px(6.))
        .py(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(10.))
        .bg(theme::surface_alt())
        .text_size(px(12.))
        .line_height(px(15.))
        .child(
            div()
                .size(px(30.))
                .flex_none()
                .rounded(px(6.))
                .overflow_hidden()
                .bg(theme::surface())
                .flex()
                .items_center()
                .justify_center()
                .child(match picture {
                    Some(picture) => gpui::img(picture)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element(),
                    None => theme::icon("file-text", 15., theme::muted()).into_any_element(),
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().font_weight(gpui::FontWeight::MEDIUM).child(name.clone()))
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(format!("{kind} · Ready")),
                ),
        )
        .child(
            div()
                .id(("remove-attachment", index))
                .role(gpui::Role::Button)
                .aria_label(format!("Remove {name}"))
                .size(px(22.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(gpui::MouseButton::Left, theme::keep_press)
                .when_some(remove, |button, remove| {
                    button
                        .cursor_pointer()
                        .hover(|button| button.bg(theme::hover()))
                        .on_click(remove)
                })
                .child(theme::icon(
                    "x",
                    12.,
                    if removable { theme::muted() } else { theme::faint() },
                )),
        )
}

/// A panel at the window's right edge comes in from that side.
fn side_panel(id: &'static str, panel: AnyElement) -> impl IntoElement {
    theme::arrive(
        div().flex_none().h_full().flex().child(panel),
        id,
        240,
        ease_out_quint(),
        gpui::point(24., 0.),
    )
}

/// The window moves when its title area is dragged: the title bar is part of the content.
fn drag_area(area: gpui::Div) -> gpui::Div {
    area.on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
        window.start_window_move()
    })
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        theme::set_dark(matches!(
            window.appearance(),
            gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
        ));
        #[cfg(feature = "snapshots")]
        if let Some(dark) = snapshot::forced_dark() {
            theme::set_dark(dark);
        }
        // Calibrated for Poppins's x-height and geometry; GPUI sizes text from the rem.
        window.set_rem_size(px(14.5));
        self.animate_bots_page(window, cx);
        self.viewport = window.viewport_size();
        let viewport_w = f32::from(self.viewport.width);
        self.workspace
            .update(cx, |panel, _| panel.set_viewport_width(viewport_w));
        // The typing dots follow the turn: shown until its first words, thought or tool.
        let typing = self.chat.transcript.wants_typing(self.chat.streaming);
        self.chat.transcript.set_typing(typing);
        let history_actions = self.history_actions();
        let chat = &mut self.chat;
        chat.transcript.set_turn_running(chat.streaming);
        chat.transcript.set_history_actions(history_actions);
        chat.transcript.set_status(chat.status.clone());
        self.sync_header_tick(cx);
        let now = crate::transcript::epoch_now();
        let next = self.chat.transcript.next_reset(now).into_iter()
            .chain(self.split.as_ref().and_then(|split| self.live.get(&split.key))
                .and_then(|chat| chat.transcript.next_reset(now)))
            .min();
        if let Some(reset) = next {
            let due = reset.min(now + 60);
            if self.failure_tick.as_ref().is_none_or(|(scheduled, _)| due < *scheduled) {
                self.failure_tick = Some((due, cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs((due - now) as u64)).await;
                    let _ = this.update(cx, |this, cx| {
                        this.failure_tick = None;
                        cx.notify();
                    });
                })));
            }
        } else {
            self.failure_tick = None;
        }
        self.sync_background_screen(cx);
        if let Some(chat) = self
            .split
            .as_ref()
            .and_then(|split| self.live.get_mut(&split.key))
        {
            let typing = chat.transcript.wants_typing(chat.streaming);
            chat.transcript.set_typing(typing);
            chat.transcript.set_turn_running(chat.streaming);
            chat.transcript.set_status(chat.status.clone());
        }
        if self.settings_open {
            return div()
                .id("desktop")
                .font_family(theme::FONT_UI)
                .text_size(px(14.))
                .line_height(px(21.))
                .bg(theme::window())
                .text_color(theme::text())
                .flex()
                .flex_col()
                // The Settings sidebar's column runs up under the window's buttons, as in the sketch.
                .child(
                    drag_area(div()).h(px(30.)).flex_none().flex().child(
                        div()
                            .w(px(crate::settings::SIDEBAR_WIDTH))
                            .h_full()
                            .bg(theme::sidebar())
                            .border_r_1()
                            .border_color(theme::border()),
                    ),
                )
                .children(theme::context_menu(self.viewport, cx))
                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                    crate::select::pressed_elsewhere(window, cx)
                })
                .on_action(cx.listener(|this, _: &ShowSettings, _, cx| this.show_settings(cx)))
                .on_action(
                    cx.listener(|this, _: &ShowPalette, window, cx| this.show_palette(window, cx)),
                )
                .on_action(cx.listener(|this, _: &ClosePalette, window, cx| {
                    if theme::close_menu(window, cx) {
                        return;
                    }
                    let dismissed = this
                        .settings
                        .update(cx, |settings, cx| settings.dismiss(window, cx));
                    if !dismissed {
                        this.hide_settings(cx);
                        if this.kanban.open {
                            window.focus(&this.kanban_focus, cx);
                        }
                        cx.notify();
                    }
                }))
                .on_action(cx.listener(|_, _: &crate::composer::Copy, window, cx| {
                    if let Some(text) = crate::select::selected_text(cx) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        crate::select::fade_out(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                    let handled = this.settings.update(cx, |settings, cx| {
                        settings.step_confirm_focus(true, window, cx)
                    });
                    if !handled {
                        window.focus_next(cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusPrev, window, cx| {
                    let handled = this.settings.update(cx, |settings, cx| {
                        settings.step_confirm_focus(false, window, cx)
                    });
                    if !handled {
                        window.focus_prev(cx);
                    }
                }))
                .size_full()
                .child(div().flex_1().min_h_0().child(self.settings.clone()));
        }
        let sidebar = self.sidebar(cx);
        let palette = self.palette_open.then(|| self.render_palette(cx));
        let history = list(
            self.chat.transcript.list.clone(),
            cx.processor(|this, index: usize, _, cx| {
                let listener =
                    cx.listener(move |this, action: &RowAction, window, cx| match action {
                        RowAction::ToggleTool => {
                            this.chat.transcript.toggle_tool(index);
                            cx.notify();
                        }
                        RowAction::ToggleRun => {
                            this.chat.transcript.toggle_run(index);
                            cx.notify();
                        }
                        RowAction::ToggleStep(step) => {
                            this.chat.transcript.toggle_step(*step);
                            cx.notify();
                        }
                        RowAction::SwitchModel => {
                            if this.history_actions() && !this.model_open {
                                this.toggle_model_picker(window, cx);
                            }
                        }
                        RowAction::Retry => this.retry_reply(cx),
                        RowAction::ShowFullRequest => {
                            this.chat.transcript.toggle_full_request(index);
                            cx.notify();
                        }
                        RowAction::OpenProcesses => this.open_processes(cx),
                        RowAction::AnswerApproval(choice, target) => {
                            this.answer_approval(index, *choice, target, cx)
                        }
                        RowAction::Clarify(action) => this.clarify_action(index, *action, cx),
                        RowAction::OpenFile(file) => this.open_file(file, window, cx),
                        RowAction::PreviewFile(file) => this.preview_file(file, window, cx),
                        RowAction::ExpandPictures => {
                            this.chat.transcript.expand_pictures(index);
                            cx.notify();
                        }
                        RowAction::ShowMedia(file) => this.show_media(file, cx),
                        RowAction::Secure(skip) => this.secure_action(index, *skip, cx),
                        RowAction::ToggleThought => {
                            this.chat.transcript.toggle_thought(index);
                            cx.notify();
                        }
                        RowAction::Rewind(row) => {
                            this.confirm_delete = Some(Confirm::Rewind(*row));
                            cx.notify();
                        }
                        RowAction::Branch(row) => {
                            this.chat_work(crate::chat_tools::ChatWork::BranchFrom(*row), cx)
                        }
                    });
                this.fetch_media(index, cx);
                let media_ctx = MediaContext {
                    gateway: &this.chat.gateway,
                    cwd: this.chat.cwd.as_deref(),
                };
                let bot_mark = this.owner_spec(&this.chat.gateway, &this.chat.profile);
                this.chat.transcript.render_row(
                    index,
                    true,
                    this.can_control(),
                    this.chat.prompt_in_flight == Some(index),
                    media_ctx,
                    Some(&bot_mark),
                    cx,
                    move |action, window, cx| listener(&action, window, cx),
                )
            }),
        )
        .size_full();
        let can_attach = self.can_attach();
        let staged = (!self.chat.attachments.is_empty()).then(|| {
            let chips = self
                .chat
                .attachments
                .iter()
                .enumerate()
                .map(|(index, path)| {
                    let picture = match crate::media::get(cx, &MediaKey::Local(path.clone())) {
                        Some(crate::media::Media::Ready(preview)) => Some(preview.picture.clone()),
                        _ => None,
                    };
                    let remove = can_attach.then(|| {
                        cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                            if this.can_attach() && index < this.chat.attachments.len() {
                                this.chat.attachments.remove(index);
                                this.save_active_draft(cx);
                                this.clear_share_landed_notice_if_empty(cx);
                                this.update_composer(cx);
                            }
                        })
                    });
                    staged_chip(index, path, picture.map(Into::into), remove).into_any_element()
                })
                .collect::<Vec<_>>();
            div()
                .flex()
                .flex_wrap()
                .overflow_hidden()
                .gap(px(6.))
                .children(chips)
                .into_any_element()
        });
        let model_picker = self.model_picker(cx);
        let effort_picker = self.effort_picker(cx);
        let input = self.composer.read(cx).content.trim_start();
        let can_submit = self.connected && can_attach
            && (!input.trim().is_empty() || !self.chat.attachments.is_empty());
        // The composer lent to a chat on its way (§3o.C) has none of the shown chat's turn.
        let lent = self.lent_opening().is_some();
        let can_steer = self.chat.streaming
            && !lent
            && !self.holds_picks()
            && !input.trim().is_empty()
            && !input.starts_with('/')
            && self.chat.attachments.is_empty();
        let stopping = self.chat.stop_in_flight.is_some() && !lent;
        let can_stop = self.can_stop();
        let round = |id: &'static str, fill: gpui::Rgba| {
            div()
                .id(id)
                .size(px(tokens::COMPOSER_ACTION))
                .flex_none()
                .rounded_full()
                .bg(fill)
                .flex()
                .items_center()
                .justify_center()
        };
        // Nothing to send: a quiet arrow on SURFACE_ALT. Something to send: an ACCENT circle
        // whose arrow springs upright on `bounce`.
        let draft_sending = self.active_draft.as_ref().is_some_and(|d| d.is_sending());
        // §3o.C: while the chat's new messages load (and what was picked meanwhile is applied),
        // the same ring takes Send's place; it cannot be pressed.
        let loading_new = self.send_loading();
        let send = if draft_sending || loading_new {
            let indicator: AnyElement = if theme::reduce_motion() {
                theme::icon("circle-dashed", 16., theme::accent()).into_any_element()
            } else {
                theme::busy_ring(16.).into_any_element()
            };
            round("send-ring", theme::surface_alt())
                .when(loading_new && !draft_sending, |ring| {
                    ring.role(gpui::Role::Label)
                        .aria_label("Loading new messages")
                        .tooltip(theme::tooltip("Loading new messages"))
                })
                .child(indicator)
                .into_any_element()
        } else {
            let send = round(
                "send",
                if can_submit {
                    theme::accent()
                } else {
                    theme::surface_alt()
                },
            )
            .child(if can_submit {
                theme::glyph_in(
                    "send-glyph",
                    "arrow-up",
                    16.,
                    theme::on_accent(),
                    -0.25,
                    0.4,
                )
                .into_any_element()
            } else {
                theme::icon("arrow-up", 16., theme::muted()).into_any_element()
            })
            .tooltip(theme::tooltip("Send (Return)"))
            .when(can_submit, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.opacity(0.88))
                    .active(|button| button.opacity(0.7))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.composer
                            .update(cx, |input, cx| input.submit_current(window, cx));
                    }))
            });
            // Lights up when there is something to send, rather than switching.
            if can_submit {
                let fade = if theme::reduce_motion() {
                    crate::motion::reduced(theme::QUICK)
                } else {
                    theme::QUICK
                };
                send.with_animation(
                    "send-ready",
                    Animation::new(Duration::from_millis(fade)).with_easing(theme::smooth()),
                    |button, delta| button.bg(theme::mix(theme::surface_alt(), theme::accent(), delta)),
                )
                .into_any_element()
            } else {
                send.into_any_element()
            }
        };
        let composer_actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                theme::icon_button(
                    "add-attachment",
                    "paperclip",
                    "Attach files",
                    false,
                    can_attach,
                )
                .when(can_attach, |button| {
                    button.on_click(cx.listener(|this, _, _, cx| this.choose_attachments(cx)))
                }),
            )
            .child(composer_pickers(&self.composer_pills_scroll, model_picker, effort_picker))
            .child(div().flex_1())
            .when(input.is_empty(), |row| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(theme::faint())
                        .child("↵ send    / commands"),
                )
            })
            .when(can_steer, |row| {
                // A SURFACE_ALT chip, only while a turn runs and there is text; the arrow queues.
                row.child(theme::arrive(
                    div()
                        .id("steer")
                        .role(gpui::Role::Button)
                        .aria_label("Steer")
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|style| style.border_2().border_color(theme::accent()))
                        .h(px(32.))
                        .px(px(12.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .rounded_full()
                        .bg(theme::surface_alt())
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|chip| chip.bg(theme::selected()))
                        .on_mouse_down(gpui::MouseButton::Left, theme::keep_press)
                        .child(theme::icon("corner-down-right", 14., theme::text()))
                        .child("Steer")
                        .tooltip(theme::tooltip(
                            "Send into the running turn instead of queueing",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.steer(cx))),
                    "steer-in",
                    theme::QUICK,
                    theme::smooth(),
                    gpui::point(0., 0.),
                ))
            })
            .when((self.chat.streaming && !lent) || stopping, |row| {
                // While the agent works: an ACCENT circle with a rounded stop square.
                row.child(theme::arrive(
                    round("stop-reply", theme::accent())
                        .role(gpui::Role::Button)
                        .aria_label("Stop generating")
                        .child(theme::glyph_in(
                            "stop-glyph",
                            "stop",
                            14.,
                            theme::on_accent(),
                            0.,
                            0.4,
                        ))
                        .tooltip(theme::tooltip("Stop generating (⌘.)"))
                        .when(can_stop, |button| {
                            button
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|style| style.border_2().border_color(theme::on_accent()))
                                .cursor_pointer()
                                .hover(|button| button.opacity(0.88))
                                .active(|button| button.opacity(0.7))
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                        }),
                    "stop-in",
                    theme::QUICK,
                    theme::smooth(),
                    gpui::point(0., 0.),
                ))
            })
            .child(send);
        let composer_focused = self.composer_focus(cx).is_focused(window);
        // §3o.C: a chat on its way that is not loaded here has the composer under its copy or
        // the grey shapes; the shown chat's column, and its composer, are not drawn.
        let (composer_actions, loading_composer) = if self.opening().is_some_and(|o| !o.in_place) {
            let pill = composer_pill(composer_focused, None, self.composer.clone(), composer_actions);
            (None, Some(pill))
        } else {
            (Some(composer_actions), None)
        };
        let completions = composer_focused.then(|| self.completion_list(cx)).flatten();
        let confirmation =
            self.chat
                .model_confirmation
                .as_ref()
                .map(|(model, _, detail)| {
                    let can_confirm = self.connected && self.can_switch();
                    let notice =
                        hermes_core::design::model_switch_notice(detail.clone(), model.clone());
                    div().mx_6().occlude().child(crate::theme::model_switch_notice_card(
                        "chat-model-confirm",
                        &notice,
                        can_confirm,
                        cx.listener(|this, _, _, cx| {
                            this.chat.model_confirmation = None;
                            cx.notify();
                        }),
                        cx.listener(|this, _, _, cx| {
                            if let Some((model, provider, _)) = this.chat.model_confirmation.take()
                                && this.send(
                                    Request::ConfirmModel {
                                        gateway: this.chat.gateway.clone(),
                                        id: this.chat.id.clone(),
                                        profile: this.chat.profile.clone(),
                                        model,
                                        provider,
                                    },
                                    cx,
                                )
                            {
                                this.busy = true;
                                this.update_composer(cx);
                            }
                        }),
                    ))
                });
        let kanban_main = self.kanban.open.then(|| self.kanban_main_view(cx));
        let kanban_detail = self
            .kanban_docked_detail()
            .then(|| self.kanban_task_view(true, cx));
        let group = if self.groups.open.is_some() {
            self.group_view(cx)
        } else {
            div().into_any_element()
        };
        let chat_actions = self.chat_actions(cx);
        let delete_confirmation = self.delete_confirmation(cx);
        // A messaging chat the platform has moved on from (a new session took its place).
        let closed = self.closed_on();
        let header = drag_area(div())
            .h(px(52.))
            .flex_none()
            .px_4()
            .border_b_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .gap_1()
            .when_else(
                self.renaming,
                |header| {
                    header.child(
                        div()
                            .flex_1()
                            .on_mouse_down(gpui::MouseButton::Left, theme::keep_press)
                            .min_w_0()
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::border())
                            .child(self.rename_input.clone()),
                    )
                },
                |header| {
                    let mut pills = Vec::new();
                    if self.session.is_some() && self.split.is_none() {
                        pills.push(
                            div()
                                .flex_none()
                                .px_2()
                                .rounded_full()
                                .bg(theme::hover())
                                .text_xs()
                                .text_color(theme::muted())
                                .child(self.chat.profile.clone())
                                .into_any_element(),
                        );
                    }
                    if let Some(platform) = closed.clone() {
                        pills.push(
                            div()
                                .id("chat-closed")
                                .flex_none()
                                .px_2()
                                .rounded_full()
                                .bg(theme::warning_soft())
                                .text_xs()
                                .text_color(theme::warning())
                                .child("Closed")
                                .tooltip(theme::tooltip(format!(
                                    "This chat ended in {platform}: new messages there go to a newer session."
                                )))
                                .into_any_element(),
                        );
                    }
                    let header_title = if let Some(proj) = self
                        .active_draft
                        .as_ref()
                        .and_then(|d| d.project_label.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        format!("{proj} › {}", self.chat.title)
                    } else {
                        self.chat.title.clone()
                    };
                    let status = if let Some(draft) = self.active_draft.as_ref() {
                        Some(hermes_core::design::draft_header_subtitle(
                            draft.phase.clone(),
                            draft.project_label.clone(),
                            draft.profile.clone(),
                        ))
                    } else {
                        self.session
                            .is_some()
                            .then(|| self.chat.header_status_text())
                            .flatten()
                    };
                    let mut spec = self.owner_spec(&self.chat.gateway, &self.chat.profile);
                    spec.status = hermes_core::BotRowStatus {
                        working: self.chat.streaming
                            || (self.draft_just_promoted && !theme::reduce_motion()),
                        needs_you: self.chat.transcript.waiting() > 0,
                        error: self.chat.transcript.ends_in_error(),
                        ..Default::default()
                    };
                    let status_flags = spec.status;
                    let header_avatar = crate::bot_mark::bot_ball_with_status(spec, 34., status_flags, theme::window());
                    header.child(chat_header_title(
                        header_title.into(),
                        header_avatar,
                        status,
                        None,
                        pills,
                    ))
                },
            )
            .children(chat_actions)
            .when(self.session.is_some(), |header| {
                header.child(
                    theme::icon_button(
                        "workspace-toggle",
                        "panel-right",
                        "Workspace",
                        self.workspace_open,
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_workspace(cx))),
                )
            });
        let split_pane = self.split_pane(cx);
        let split_left = self.split.as_ref().is_some_and(|split| split.left);
        let tab_bar = self.tab_bar(cx);
        let has_target = self.session.is_some() || self.active_draft.is_some();
        let chat_visible = kanban_main.is_none()
            && self.groups.open.is_none()
            && self.opening().is_none_or(|opening| opening.in_place);
        let scroll_button = if chat_visible && self.session.is_some() {
            self.scroll_button(window, cx)
        } else {
            None
        };
        let (link_banner, link_pill) = self.link_state(cx);
        let link_shown = link_banner.is_some() || link_pill.is_some();
        // A drag that left the window, or ended, takes the overlay with it.
        if !cx.has_active_drag() {
            self.dropping = None;
        }
        let drop_overlay = self.dropping.clone().map(drop_overlay);
        let empty_chat = (has_target
            && self.opening.is_none()
            && self.chat.transcript.is_empty()
            && !self.chat.transcript.typing()
            && !self.chat.streaming)
            .then(|| self.empty_chat());
        let queue = self.queue_panel(cx);
        let retained_bars = self
            .chat
            .submit
            .retained()
            .iter()
            .enumerate()
            .map(|(index, retained)| {
                // README §2 "Over the composer": the held draft on SURFACE with a WARNING
                // hairline when it may not have gone; a saved draft is quieter.
                let (label, warn) = match retained.kind {
                    crate::chat_submit::RetainedChatDraftKind::Unsent => {
                        ("Unsent message kept", true)
                    }
                    crate::chat_submit::RetainedChatDraftKind::MaybeSent => {
                        ("May have been sent (check chat before retrying)", true)
                    }
                    crate::chat_submit::RetainedChatDraftKind::Stashed => ("Saved draft", false),
                };
                let preview = crate::chat_submit::preview_chat_draft(&retained.draft);
                let can_restore = !self.chat.submit.sending;
                let mut hairline = theme::warning();
                hairline.a *= 0.5;
                let link = |id: (&'static str, usize), label: &'static str, enabled: bool| {
                    div()
                        .id(id)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .flex_none()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(8.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if enabled { theme::text() } else { theme::faint() })
                        .when(enabled, |link| {
                            link.cursor_pointer().hover(|link| link.bg(theme::hover()))
                        })
                        .child(label)
                };
                div()
                    .occlude()
                    .pl(px(14.))
                    .pr(px(8.))
                    .py(px(7.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if warn { hairline } else { theme::border() })
                    .bg(theme::surface())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .when(warn, |bar| {
                        bar.child(theme::icon("triangle-alert", 14., theme::warning()))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{label}: {preview}")),
                    )
                    .child(
                        link(("restore-chat-draft", index), "Restore", can_restore).when(
                            can_restore,
                            |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.restore_retained_chat_draft(index, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        link(("discard-chat-draft", index), "Discard", true).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.discard_retained_chat_draft(index, cx);
                            }),
                        ),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let todos = self.todo_panel(cx);
        let prompt_toast = if chat_visible {
            self.prompt_toast(window, cx)
        } else {
            None
        };
        let background_bar = self
            .session
            .is_some()
            .then(|| self.background_bar(&self.chat, false, cx))
            .flatten();
        let preview_artifacts = self.preview_artifacts_row(window, cx);
        // A chat loaded here and read again shows itself under the line (§3o.B round 2).
        let in_place_status = self
            .opening()
            .is_some_and(|opening| opening.in_place)
            .then(|| self.history_status(cx))
            .flatten()
            .map(|status| {
                div()
                    .absolute()
                    .top(px(10.))
                    .left_0()
                    .right_0()
                    .px_4()
                    .flex()
                    .justify_center()
                    .child(status)
            });
        let chat = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .capture_action(cx.listener(|this, _: &crate::composer::Up, window, cx| {
                if !this.completions.is_empty() && this.composer_focus(cx).is_focused(window) {
                    cx.stop_propagation();
                    this.move_completion(-1, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::composer::Down, window, cx| {
                if !this.completions.is_empty() && this.composer_focus(cx).is_focused(window) {
                    cx.stop_propagation();
                    this.move_completion(1, cx);
                }
            }))
            .capture_action(
                cx.listener(|this, _: &crate::composer::Submit, window, cx| {
                    if !this.completions.is_empty() && this.composer_focus(cx).is_focused(window) {
                        cx.stop_propagation();
                        let index = this.completion_index;
                        this.take_completion(index, window, cx);
                    }
                }),
            )
            .capture_action(cx.listener(|this, _: &FocusNext, window, cx| {
                if !this.completions.is_empty() && this.composer_focus(cx).is_focused(window) {
                    cx.stop_propagation();
                    let index = this.completion_index;
                    this.take_completion(index, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &ClosePalette, window, cx| {
                if !this.completions.is_empty() && this.composer_focus(cx).is_focused(window) {
                    cx.stop_propagation();
                    this.completions.clear();
                    cx.notify();
                }
            }))
            .relative()
            .overflow_hidden()
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(
                |this, event: &gpui::DragMoveEvent<gpui::ExternalPaths>, _, cx| {
                    let over = event.bounds.contains(&event.event.position) && this.can_attach();
                    let names = over.then(|| {
                        event
                            .drag(cx)
                            .paths()
                            .iter()
                            .map(|path| attachments::name(path))
                            .collect::<Vec<_>>()
                    });
                    if this.dropping != names {
                        this.dropping = names;
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(|this, files, _, cx| {
                this.dropping = None;
                this.dropped(files, cx)
            }))
            // A copied picture or file is attached; text goes to the composer as usual.
            .capture_action(cx.listener(|this, _: &crate::composer::Paste, _, cx| {
                if this.paste_files(cx) {
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .children(link_banner)
            .child(div().flex_1().min_h_0().relative().debug_selector(|| "chat-area".into()).when_else(
                has_target,
                |area| {
                    if let Some(empty) = empty_chat {
                        return area.child(empty).children(link_pill);
                    }
                    // A chat fades in as it takes the area; the id restarts it for each one.
                    let id = SharedString::from(format!("history/{}", self.chat.id));
                    let history = div().size_full().child(history);
                    if self.previewed.as_ref() == Some(&self.chat.id) || theme::reduce_motion() {
                        area.child(history)
                    } else {
                        area.child(
                            history.with_animation(
                                id,
                                Animation::new(Duration::from_millis(crate::motion::MICRO))
                                    .with_easing(theme::smooth()),
                                |history, delta| history.opacity(delta),
                            ),
                        )
                    }
                    .children(link_pill)
                },
                |area| {
                    area.flex()
                        .items_center()
                        .justify_center()
                        .text_color(crate::theme::muted())
                        .child(if self.current_gateway_paused() {
                            "Gateway is paused. Open a cached chat from the sidebar or Resume to connect."
                        } else if self.connected {
                            "Open a chat from the sidebar"
                        } else {
                            "Select a gateway to connect"
                        })
                },
            ).children(in_place_status));
        let show_notice = !self.notice.is_empty() && !link_shown;
        let beside_notice = scroll_button.is_some() && preview_artifacts.is_none()
            && queue.is_none() && todos.is_none() && background_bar.is_none()
            && retained_bars.is_empty() && confirmation.is_none() && delete_confirmation.is_none();
        // Keep centred share notices clear. Previews never take the anchor.
        let mut scroll_button = scroll_button;
        let mut anchor = |surface: AnyElement| {
            div()
                .relative()
                .flex()
                .flex_col()
                .children(scroll_button.take())
                .child(surface)
        };
        let composer_stack = div()
            .flex()
            .flex_col()
            .flex_none()
            // The connection speaks for itself in the banner or the pill (README §2).
            .when(show_notice, |chat| {
                // In the chat column, lined up with the composer below it. Work under way
                // ends in "…" (Connecting…, Loading sessions…) and turns a ring.
                let working = self.notice.ends_with('…');
                chat.child(
                    div()
                        .mx_auto()
                        .w_full()
                        .max_w(px(theme::CONTENT_WIDTH))
                        .px(px(31.))
                        .py_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_sm()
                        .text_color(crate::theme::muted())
                        .when(working, |line| line.child(theme::busy_ring(12.)))
                        .child(div().debug_selector(|| "notice-text".into()).min_w_0().child(self.notice.clone()))
                        .when(beside_notice, |line| {
                            // Reserve the right half plus half the wider "New messages" pill.
                            line.child(div().flex_none().w(gpui::relative(0.5)).ml(px(76.)))
                        })
                        .with_animation(
                            SharedString::from(format!("notice/{}", self.notice)),
                            Animation::new(Duration::from_millis(160)),
                            |line, delta| line.opacity(delta),
                        ),
                )
            })
            .children(confirmation)
            .children(delete_confirmation)
            .when(has_target, |chat| {
                let draft_notice = self.active_draft.as_ref().and_then(|draft| {
                    hermes_core::design::draft_composer_notice(
                        draft.phase.clone(),
                        self.connected,
                        self.chat.attachments.len() as u32,
                    )
                });
                chat.child(
                    div()
                        .mx_auto()
                        .w_full()
                        .max_w(px(theme::CONTENT_WIDTH))
                        .px(px(20.))
                        .pt(px(6.))
                        .pb(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        // README §2 "Over the composer", top to bottom: the held draft,
                        // the processes row, the to-dos, the queue, then the composer.
                        .children(retained_bars)
                        .children(background_bar)
                        .children(todos)
                        .children(preview_artifacts)
                        .children(queue)
                        .children(self.render_share_landed_notice().map(&mut anchor))
                        .children(draft_notice.map(|line| {
                            div()
                                .id("draft-composer-notice")
                                .px_3()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(line)
                        }))
                        .child(anchor(match closed.clone() {
                            // A closed chat takes no more messages: say where the talk went.
                            Some(platform) => div()
                                .occlude()
                                .px(px(14.))
                                .py(px(12.))
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(px(14.))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::surface_alt())
                                .text_sm()
                                .text_color(theme::muted())
                                .child(theme::icon("lock-keyhole", 14., theme::muted()))
                                .child(format!(
                                    "This chat is closed in {platform}. It moved to a newer chat \
                                     there; open that one from the sidebar to keep talking."
                                ))
                                .into_any_element(),
                            None => div()
                                .children(completions)
                                .children(composer_actions.map(|actions| {
                                    composer_pill(
                                        composer_focused,
                                        staged,
                                        self.composer.clone(),
                                        actions,
                                    )
                                }))
                                .into_any_element(),
                        })),
                )
            });
        let chat = chat
            .child(composer_stack)
            // Absolute overlay at the top of the chat column, above header, banners and transcript.
            .children(prompt_toast)
            // Over everything in the chat, last so it paints on top.
            .children(drop_overlay);
        let chat = match self.opening() {
            // Loaded here already: the chat itself, under the line (`in_place_status`).
            Some(opening) if opening.in_place => chat,
            Some(opening) => {
                let kept = opening.preview.as_ref().map(|preview| {
                    list(
                        preview.list.clone(),
                        cx.processor(|this, index: usize, _, cx| {
                            match this
                                .opening
                                .as_ref()
                                .and_then(|o| o.preview.as_ref().map(|p| (&o.key.0, p)))
                            {
                                // Nothing can be answered until the chat is here.
                                Some((gateway, preview)) => preview.render_row(
                                    index,
                                    false,
                                    false,
                                    false,
                                    MediaContext { gateway, cwd: None },
                                    None,
                                    cx,
                                    |_, _, _| {},
                                ),
                                None => div().into_any_element(),
                            }
                        }),
                    )
                    .size_full()
                    .into_any_element()
                });
                let status = self.history_status(cx);
                // A failed read stops the grey shapes: nothing is on its way.
                let revealed = opening.revealed && opening.failed.is_none();
                skeleton::view(opening.title.clone(), kept, revealed, status, loading_composer)
            }
            None => chat,
        };
        div()
            .id("desktop")
            .on_action(cx.listener(|this, _: &ShowSettings, _, cx| this.show_settings(cx)))
            .on_action(cx.listener(|this, _: &StopReply, _, cx| this.stop(cx)))
            .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                crate::select::pressed_elsewhere(window, cx)
            })
            .on_action(cx.listener(|_, _: &crate::composer::Copy, window, cx| {
                if let Some(text) = crate::select::selected_text(cx) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    crate::select::fade_out(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| {
                if this.can_switch() {
                    let profile = this.session.as_ref().map(|(_, profile)| profile.clone());
                    this.open_draft(profile, None, None, None, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| this.close_shown_tab(window, cx)),
            )
            .on_action(cx.listener(|this, _: &MoveTabLeft, _, cx| this.move_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &MoveTabRight, _, cx| this.move_tab(1, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.step_tab(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, _, cx| this.step_tab(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSplit, _, cx| this.toggle_split(cx)))
            .on_action(
                cx.listener(|this, _: &ShowPalette, window, cx| this.show_palette(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ClosePalette, window, cx| this.close_palette(window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::code_view::OpenFind, w, cx| {
                if this.workspace_open && !this.has_modal_overlay(cx)
                    && let Some(cv) = this.workspace.read(cx).active_code_view(cx) { cv.update(cx, |cv, cx| cv.open_find(w, cx)); }
            }))
            .on_action(cx.listener(|this, _: &crate::code_view::OpenGoToLine, w, cx| {
                if this.workspace_open && !this.has_modal_overlay(cx)
                    && let Some(cv) = this.workspace.read(cx).active_code_view(cx) { cv.update(cx, |cv, cx| cv.open_go_to_line(w, cx)); }
            }))
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrev, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &FocusPromptToast, window, cx| {
                this.focus_prompt_toast(window, cx)
            }))
            .relative()
            .size_full()
            .flex()
            .font_family(theme::FONT_UI)
            .text_size(px(14.))
            .line_height(px(21.))
            .bg(theme::window())
            .text_color(theme::text())
            .child(sidebar)
            .map(|root| {
                if let Some(kanban) = kanban_main {
                    root.child(kanban)
                } else if self.groups.open.is_some() {
                    root.child(group)
                } else {
                    let (left, right) = if split_left {
                        (split_pane, None)
                    } else {
                        (None, split_pane)
                    };
                    root.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .children(tab_bar)
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .children(left)
                                    .child(chat)
                                    .children(right),
                            ),
                    )
                }
            })
            .when_some(kanban_detail, |root, detail| {
                root.child(side_panel("kanban-detail-in", detail))
            })
            .when(
                self.inspector.open
                    && self.session.is_some()
                    && self.groups.open.is_none()
                    && !self.kanban.open,
                |root| root.child(side_panel("inspector-in", self.inspector_view(cx))),
            )
            .when(
                self.workspace_open && self.groups.open.is_none() && !self.kanban.open,
                |root| {
                // Skip slide/opacity transform while Preview holds a NativeView (D2).
                if self.workspace.read(cx).is_preview_active() {
                    root.child(
                        div()
                            .flex_none()
                            .h_full()
                            .flex()
                            .child(self.workspace.clone()),
                    )
                } else {
                    root.child(side_panel(
                        "workspace-in",
                        self.workspace.clone().into_any_element(),
                    ))
                }
            })
            .children(self.bots_sheet_open.then(|| self.render_bots_sheet(cx)))
            .children(self.move_picker(cx))
            .children(self.kanban.open.then(|| self.kanban_overlay(cx)).flatten())
            .children(palette)
            .children(self.render_share_picker(cx))
            .children(self.render_viewer(cx))
            .children(theme::context_menu(self.viewport, cx))
    }
}

impl Desktop {
    /// How the shown gateway's connection shows (README §2 "Notices and banners"): paused, down or
    /// failed, a banner under the header (glyph · words · action; DANGER only for Failed); dialling
    /// again, a quiet pill at the top of the thread, so nothing in it moves.
    fn link_state(&self, cx: &mut Context<Self>) -> (Option<AnyElement>, Option<AnyElement>) {
        let Some(id) = self.gateway.clone() else {
            return (None, None);
        };
        let banner = |glyph: &'static str,
                      ink: gpui::Rgba,
                      words: String,
                      failed: bool,
                      action: Option<(&'static str, gpui::AnyElement)>| {
            div()
                .flex_none()
                .px(px(28.))
                .py(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .bg(theme::sidebar())
                .border_b_1()
                .border_color(theme::border())
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(if failed { theme::text() } else { theme::muted() })
                .child(theme::icon(glyph, 15., ink))
                .child(div().flex_1().min_w_0().truncate().child(words))
                .children(action.map(|(_, action)| action))
                .into_any_element()
        };
        let action = |key: &'static str, label: &'static str| {
            div()
                .id(key)
                .role(gpui::Role::Button)
                .aria_label(label)
                .flex_none()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .text_color(theme::text())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|button| button.bg(theme::hover()))
                .child(label)
        };
        if self.is_gateway_paused(&id) {
            let resume = action("resume", "Resume").on_click(cx.listener(move |this, _, _, cx| {
                this.set_gateway_paused(id.clone(), false, cx);
            }));
            return (
                Some(banner(
                    "pause",
                    theme::muted(),
                    "Gateway paused".into(),
                    false,
                    Some(("resume", resume.into_any_element())),
                )),
                None,
            );
        }
        let status = self.statuses.get(&id);
        let sign_in = self.gateways.iter().find(|g| g.id == id)
            .is_some_and(|g| crate::gateway_auth::banner_action_is_sign_in(g, status));
        let sign_in_btn = sign_in.then(|| {
            let edit_id = id.clone();
            action("sign-in", "Sign in")
                .on_click(cx.listener(move |this, _, _, cx| this.open_gateway_editor(edit_id.clone(), cx)))
                .into_any_element()
        });
        let reconnect = self.reconnectable().map(|id| {
            action("reconnect", "Retry")
                .on_click(cx.listener(move |this, _, _, cx| this.connect_gateway(id.clone(), true, cx)))
                .into_any_element()
        });
        match status {
            Some(ConnectionStatus::Failed { message }) => (
                Some(banner(
                    "octagon-alert",
                    theme::danger(),
                    message.clone(),
                    true,
                    sign_in_btn.map(|b| ("sign-in", b)).or_else(|| reconnect.map(|b| ("retry", b))),
                )),
                None,
            ),
            Some(ConnectionStatus::Disconnected) | None if !self.connected && (sign_in || status.is_some()) => (
                Some(banner(
                    if sign_in { "lock-keyhole" } else { "wifi-off" },
                    theme::muted(),
                    if sign_in { "Signed out" } else { "Not connected" }.into(),
                    false,
                    sign_in_btn.map(|b| ("sign-in", b)).or_else(|| reconnect.map(|b| ("connect", b))),
                )),
                None,
            ),
            Some(ConnectionStatus::Reconnecting { .. } | ConnectionStatus::Connecting)
                if !self.connected =>
            {
                let words = if matches!(
                    self.statuses.get(&id),
                    Some(ConnectionStatus::Connecting)
                ) {
                    "Connecting…"
                } else {
                    "Reconnecting…"
                };
                let pill = div()
                    .absolute()
                    .top(px(10.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(6.))
                            .rounded_full()
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::surface_alt())
                            .shadow_md()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .child(theme::busy_ring(12.))
                            .child(words),
                    );
                (
                    None,
                    Some(
                        theme::arrive(pill, "link-pill-in", theme::MOVE, theme::spring(), gpui::point(0., -6.))
                            .into_any_element(),
                    ),
                )
            }
            _ => (None, None),
        }
    }

    /// A chat with nothing in it yet (README §2 "Empty", the approved `mono-desktop-empty`): the
    /// greeting, "What should we look at?" and where the first message goes; no suggestion cards.
    /// A bot's chat shows the bot: its mark, name and description.
    fn empty_chat(&self) -> AnyElement {
        let column = div()
            .w_full()
            .max_w(px(theme::CONTENT_WIDTH))
            .px(px(32.))
            .flex()
            .flex_col()
            .gap(px(6.));
        let column = match self.active_bot() {
            Some(bot) => {
                let spec = self.bot_mark_spec(&bot, None);
                let name = bot
                    .profile
                    .display_name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| bot.name().to_owned());
                column
                    .gap(px(8.))
                    .child(crate::bot_mark::bot_mark(spec, 56.))
                    .child(
                        div()
                            .text_size(px(19.))
                            .line_height(px(25.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .children(bot.profile.description.clone().filter(|d| !d.trim().is_empty()).map(
                        |description| {
                            div()
                                .text_size(px(13.))
                                .line_height(px(19.))
                                .text_color(theme::muted())
                                .child(description)
                        },
                    ))
            }
            None if !self.chat.profile.is_empty() && self.chat.profile != "default" => {
                let spec = self.owner_spec(&self.chat.gateway, &self.chat.profile);
                let name = spec.name.clone();
                column.child(crate::bot_mark::bot_mark(spec, 56.))
                    .child(div().text_size(px(19.)).child(format!("New chat with {name}")))
                    .child(div().text_color(theme::muted()).child(format!(
                        "Fresh context. Memory, skills and routines are shared with {name}’s other chats.")))
            }
            None => {
                let (hello, name) = crate::chat_view::greeting(local_hour(), &owner_full_name());
                let big = |text: String| {
                    div()
                        .text_size(px(30.5))
                        .line_height(px(35.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(text)
                };
                column
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(big(hello))
                            .children(name.map(big)),
                    )
                    .child(big(crate::chat_view::EMPTY_ASK.into()).text_color(theme::muted()))
                    .child(
                        div()
                            .mt(px(10.))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(theme::muted())
                            .child(crate::chat_view::empty_facts(&self.chat.profile)),
                    )
            }
        };
        // A flexible spacer consumes only spare height. In a short window the
        // column keeps its natural height and the greeting scrolls within the area.
        div()
            .id("empty-chat-scroll")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_1().min_h_0())
            .child(theme::arrive(
                column.debug_selector(|| "empty-chat".into()).flex_none(),
                SharedString::from(format!("empty-chat/{}", self.chat.id)),
                theme::MOVE,
                theme::spring(),
                gpui::point(0., tokens::RISE_TRAVEL),
            ))
            .child(div().flex_none().h(px(28.)))
            .into_any_element()
    }
}

/// Files dragged over the chat (README §2 "Attach, drop"): the chat under WINDOW at 90 %, a 2 px
/// dashed ACCENT_LINE frame r20, an upload glyph in a 52 circle, "Drop to attach" and the names.
/// It takes no presses: the drop lands on the chat under it.
fn drop_overlay(names: Vec<String>) -> AnyElement {
    let mut veil = theme::window();
    veil.a = 0.9;
    let overlay = div()
        .absolute()
        .inset_0()
        .bg(veil)
        .p(px(16.))
        .child(
            div()
                .size_full()
                .rounded(px(20.))
                .border_2()
                .border_dashed()
                .border_color(theme::accent_line())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(
                    div()
                        .size(px(52.))
                        .rounded_full()
                        .bg(theme::surface_alt())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(theme::icon("upload", 22., theme::text())),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("Drop to attach"),
                )
                .child(
                    div()
                        .max_w(px(420.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme::muted())
                        .child(names.join(", ")),
                ),
        );
    theme::arrive(overlay, "drop-overlay-in", theme::QUICK, theme::smooth(), gpui::point(0., 0.))
        .into_any_element()
}

/// The owner's full name as macOS has it, read once.
fn owner_full_name() -> String {
    thread_local! {
        static NAME: String = objc2_foundation::NSFullUserName().to_string();
    }
    NAME.with(Clone::clone)
}

/// The hour on the owner's clock.
fn local_hour() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    let offset = objc2_foundation::NSTimeZone::localTimeZone().secondsFromGMT() as i64;
    crate::chat_view::local_hour(now, offset)
}

#[cfg(test)]
impl Desktop {
    pub(crate) fn set_test_requests_and_open_settings(
        &mut self,
        requests: tokio::sync::mpsc::UnboundedSender<Request>,
        cx: &mut Context<Self>,
    ) {
        self.requests = requests;
        self.show_settings(cx);
    }

    pub(crate) fn test_settings(&self) -> Entity<Settings> {
        self.settings.clone()
    }

    pub(crate) fn is_settings_open(&self) -> bool {
        self.settings_open
    }

    pub(crate) fn is_palette_open(&self) -> bool {
        self.palette_open
    }

    pub(crate) fn test_open_alerted(&mut self, key: (String, String), cx: &mut Context<Self>) {
        self.open_alerted(key, cx);
    }

    pub(crate) fn test_show_settings(&mut self, cx: &mut Context<Self>) {
        self.show_settings(cx);
    }
}

/// Shared chat header title block: the 24 px busy ring leading it while a turn runs (`ring`, as
/// Owner face, title and status.
pub(super) fn chat_header_title(
    title: SharedString,
    header_avatar: AnyElement,
    status: Option<String>,
    title_color: Option<gpui::Rgba>,
    pills: impl IntoIterator<Item = gpui::AnyElement>,
) -> gpui::AnyElement {
    let title_row = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .when_some(title_color, |row, color| row.text_color(color))
                .child(title),
        )
        .children(pills);
    let column = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .justify_center()
        .child(title_row)
        .when_some(status, |col, status| {
            let needs_you = status == "Needs you";
            let dot = if needs_you {
                let mut halo = theme::warning();
                halo.a = tokens::status_dot_ring_opacity(theme::is_dark());
                div()
                    .size(px(tokens::STATUS_DOT))
                    .flex_none()
                    .rounded_full()
                    .bg(theme::warning())
                    .shadow(vec![gpui::BoxShadow {
                        color: halo.into(),
                        offset: gpui::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(tokens::STATUS_DOT_RING),
                        inset: false,
                    }])
                    .into_any_element()
            } else {
                theme::pulse_dot(tokens::STATUS_DOT)
            };
            col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(2.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(theme::muted())
                    .child(dot)
                    .child(theme::tabular(status).min_w_0().truncate()),
            )
        });
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .child(header_avatar)
        .child(column)
        .into_any_element()
}

#[cfg(test)]
mod preview_activation_tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn activating_preview_from_workspace_requests_projects(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            (d.requests, d.connected, d.gateway, d.chat.gateway, d.workspace_open) =
                (tx, true, Some("gw-1".into()), "gw-1".into(), true);
            d.sync_workspace(cx);
            d
        });
        assert!(!view.read_with(cx, |d, _| d.projects_requested));
        for file in [None, Some("/srv/proj/index.html")] {
            view.update(cx, |d, cx| {
                d.projects_requested = false;
                d.workspace.update(cx, |ws, cx| ws.test_activate_preview(file, cx));
            });
            cx.run_until_parked();
            assert!(view.read_with(cx, |d, _| d.projects_requested));
        }
    }
}

#[cfg(test)]
mod bot_row_window_tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};
    use hermes_core::{BotMeta, BotRoster, BotSession, ProfileSummary};

    fn sample_roster() -> BotRoster {
        let profile = |name: &str, sess: &str| ProfileSummary {
            name: name.into(),
            display_name: None,
            is_default: name == "default",
            model: None,
            provider: None,
            description: None,
            path: None,
            has_avatar: false,
            previous_names: Vec::new(),
            canonical_session: Some(BotSession {
                id: sess.into(),
                resolved_id: None,
                title: None,
                root_title: None,
                preview: None,
                last_active: Some(100.0),
                message_count: None,
                live_message_count: None,
            }),
            last_session: None,
            bot_meta: Some(BotMeta::default()),
            ui_meta_json: None,
            bot_meta_revision: None,
        };
        BotRoster {
            profiles: vec![profile("default", "s-def"), profile("Atlas", "s-atlas")],
            bot_mode_protocol: false,
            install_id: None,
        }
    }

    #[test]
    fn persisted_bots_tab_recovers_to_chats() {
        assert_eq!(Tab::named("Bots"), Tab::Chats);
        assert_eq!(Tab::named("Projects"), Tab::Projects);
        assert_eq!(Tab::named("Telegram"), Tab::Messaging);
    }

    /// The bot row is part of the `sidebar-list` scroll content (not pinned above it): wheeling
    /// the chat list moves it up with the chats.
    #[gpui::test]
    fn the_bot_row_scrolls_with_the_chat_list(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let roster = sample_roster();
        let chat = |i: u64| hermes_core::SessionSummary {
            session_id: format!("s-{i}"),
            profile: "default".into(),
            title: Some(format!("Chat {i}")),
            updated_at: Some(1_000 - i),
            started_at: Some(1),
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
        };
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut d = Desktop::new(path, Some(window), cx);
            d.requests = tx;
            d.connected = true;
            d.gateway = Some("gw-1".into());
            d.profiles = vec![hermes_core::ProfileSessions {
                profile: roster.profiles[0].clone(),
                sessions: (1..=80).map(chat).collect(),
                error: None,
                messaging: Vec::new(),
                messaging_error: None,
            }];
            d.bots = Some(Ok(roster));
            d
        });
        window_cx.run_until_parked();
        let row = |window_cx: &mut gpui::VisualTestContext| {
            view.read_with(window_cx, |d, _| d.bots_row_scroll.bounds())
        };
        let before = row(window_cx);
        assert!(before.size.height > px(0.), "the bot row is laid out");
        window_cx.simulate_mouse_down(before.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
        window_cx.run_until_parked();
        let outside = gpui::point(before.center().x - px(12.), before.bottom() + px(40.));
        window_cx.simulate_mouse_move(outside, gpui::MouseButton::Left, gpui::Modifiers::none());
        assert!(view.read_with(window_cx, |d, _| d.bots_drag.is_some_and(|drag| drag.dragging)));
        window_cx.simulate_mouse_up(outside, gpui::MouseButton::Left, gpui::Modifiers::none());
        assert!(view.read_with(window_cx, |d, _| d.bots_drag.is_none()));

        // Over the chat rows just below the bot row, inside `sidebar-list`.
        window_cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(before.center().x, before.bottom() + px(80.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-240.))),
            modifiers: gpui::Modifiers::none(),
            ..Default::default()
        });
        window_cx.run_until_parked();
        let after = row(window_cx);
        assert!(
            after.top() < before.top() - px(100.),
            "the bot row scrolls away with the chats: {before:?} -> {after:?}"
        );
    }

    /// Measure the content itself so the arrival animation and a full-height
    /// history cannot hide a misplaced greeting behind a correctly sized wrapper.
    #[gpui::test]
    fn the_empty_chat_greeting_stays_inside_the_chat_area(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut d = Desktop::new(path, Some(window), cx);
            d.requests = tx;
            d.connected = true;
            d.gateway = Some("gw-1".into());
            d.chat.profile = "default".into();
            d.chat.id = "s-empty".into();
            d.session = Some(("s-empty".into(), "default".into()));
            d
        });
        let check = |window_cx: &mut gpui::VisualTestContext| {
            window_cx.run_until_parked();
            let area = window_cx
                .debug_bounds("chat-area")
                .expect("the chat area is laid out");
            let empty = window_cx
                .debug_bounds("empty-chat")
                .expect("the empty chat shows");
            let gap = area.bottom() - empty.bottom();
            assert!(
                empty.top() >= area.top() - px(1.)
                    && gap >= px(28. - tokens::RISE_TRAVEL - 1.)
                    && gap <= px(29.),
                "the greeting stays above the composer: area {area:?}, greeting {empty:?}"
            );
        };
        check(window_cx);
        view.update(window_cx, |d, cx| {
            d.open_draft(Some("Atlas".into()), None, None, None, cx);
        });
        check(window_cx);
    }

    #[gpui::test]
    fn stale_approval_explains_why_nothing_was_sent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));
        view.update(cx, |d, cx| {
            d.requests = tx;
            d.connected = true;
            d.session = Some(("s1".into(), "default".into()));
            d.chat.set_streaming(true);
            let mut prompt = hermes_core::models::ApprovalPrompt {
                prompt_id: "ap".into(),
                execution_generation: Some(1),
                command: "pwd".into(),
                description: String::new(),
                choices: vec!["once".into()],
                replayed: false,
            };
            assert!(d.chat.transcript.add_approval(prompt.clone()));
            let stale = d.chat.transcript.approval_target(0).unwrap();
            prompt.execution_generation = Some(2);
            assert!(d.chat.transcript.add_approval(prompt));
            d.answer_approval(0, Choice::Once, &stale, cx);
            assert_eq!(d.notice, "This request changed. Review it again.");
            assert!(rx.try_recv().is_err());

            let settled = d.chat.transcript.approval_target(0).unwrap();
            d.chat.transcript.settle_prompt("ap");
            d.notice.clear();
            d.answer_approval(0, Choice::Once, &settled, cx);
            d.answer_approval(0, Choice::Once, &stale, cx);
            assert!(d.notice.is_empty());
            assert!(rx.try_recv().is_err());
        });
    }

    #[gpui::test]
    fn reply_retry_ignores_staged_files(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            d.requests = tx;
            d.connected = true;
            d.session = Some(("s1".into(), "default".into()));
            d.chat.gateway = "gw".into();
            d.chat.id = "s1".into();
            d.chat.profile = "default".into();
            d.chat.attachments.push("later.txt".into());
            d
        });
        view.update(cx, |d, cx| {
            d.retry_reply(cx);
            assert!(matches!(rx.try_recv(), Ok(Request::Slash { command, gateway, id, .. })
                if command == "/retry" && gateway == "gw" && id == "s1"));
            d.apply_slash(Ok(slash::Outcome::Send {
                text: "original".into(),
                display: "original".into(),
            }), None, cx);
            assert!(matches!(rx.try_recv(), Ok(Request::Send { text, files, .. })
                if text == "original" && files.is_empty()));
            assert_eq!(d.chat.attachments, [std::path::PathBuf::from("later.txt")]);

            d.apply_slash(
                Ok(slash::Outcome::RecoverDraft {
                    text: "undone".into(),
                    notice: "Couldn't resend; the message was undone.".into(),
                }),
                None,
                cx,
            );
            assert_eq!(d.chat.attachments, [std::path::PathBuf::from("later.txt")]);
            assert_eq!(d.chat.submit.retained().len(), 1);
            assert_eq!(d.chat.submit.retained()[0].draft.text, "undone");
            assert!(d.notice.contains("Couldn't resend; the message was undone."));
        });
    }

    #[gpui::test]
    fn bots_sheet_and_status_combinations_track_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            d.requests = tx;
            d.connected = true;
            d.gateway = Some("gw-1".into());
            d.bots = Some(Ok(sample_roster()));
            d
        });

        view.update(cx, |d, cx| d.open_all_bots(cx));
        assert!(view.read_with(cx, |d, _| d.bots_sheet_open));
        assert!(matches!(
            rx.try_recv(),
            Ok(Request::Group {
                work: crate::groups::GroupWork::List,
                ..
            })
        ));

        view.update(cx, |d, cx| d.close_all_bots(cx));
        assert!(!view.read_with(cx, |d, _| d.bots_sheet_open));

        // Open Atlas's canonical chat, mark it streaming + waiting approval.
        view.update(cx, |d, _| {
            d.session = Some(("s-atlas".into(), "Atlas".into()));
            d.chat.gateway = "gw-1".into();
            d.chat.id = "s-atlas".into();
            d.chat.profile = "Atlas".into();
            d.chat.streaming = true;
            d.chat.transcript.add_approval(hermes_core::models::ApprovalPrompt {
                prompt_id: "p-1".into(),
                execution_generation: Some(1),
                command: "run".into(),
                description: "Run command".into(),
                choices: vec!["once".into()],
                replayed: false,
            });
            d.bot_unread.insert("default".into());
        });

        view.read_with(cx, |d, _| {
            let rows = d.roster_rows();
            let atlas = rows.iter().find(|b| b.name() == "Atlas").unwrap();
            let def = rows.iter().find(|b| b.name() == "default").unwrap();
            assert_eq!(d.active_bot().as_ref().map(|b| b.id()), Some("gw-1::Atlas".into()));

            let atlas_status = d.bot_row_status(atlas);
            assert!(atlas_status.open);
            assert!(atlas_status.working);
            assert!(atlas_status.needs_you);
            assert_eq!(atlas_status.ring_kind(), hermes_core::BotRingKind::None);
            assert_eq!(d.owner_spec("gw-1", "default").name, "Hermes");
            assert_eq!(d.owner_spec("gw-1", "Atlas").name, "Atlas");
            assert!(!atlas_status.unread);

            let def_status = d.bot_row_status(def);
            assert!(!def_status.open);
            assert!(!def_status.working);
            assert!(def_status.unread);
        });
    }
}

#[cfg(test)]
mod header_ring_tests {
    use super::*;
    use crate::motion::HeaderRing;
    use gpui::{AppContext, TestAppContext};

    fn snapshot(id: &str, running: bool) -> SessionSnapshot {
        SessionSnapshot {
            session_id: id.into(),
            stored_session_id: None,
            profile: "default".into(),
            running,
            revision: None,
            execution_generation: None,
            message_count: Some(0),
            messages: Vec::new(),
            pending: Vec::new(),
            info: Default::default(),
            open_prompts: Vec::new(),
        }
    }

    fn long_ago() -> Option<Instant> {
        Instant::now().checked_sub(Duration::from_secs(5))
    }

    /// Design spec §8: a ring means a turn is running. Between turns there is none, not a still
    /// one; it comes as a turn starts and goes as it ends.
    #[test]
    fn the_header_ring_comes_and_goes_with_the_turn() {
        let mut chat = Chat::default();
        assert_eq!(chat.header_ring(), None, "between turns: no ring");
        chat.set_streaming(true);
        let started = chat.ring_flip.expect("a start sets the ring coming");
        let coming = chat.header_ring().expect("a ring while the turn runs");
        assert!(coming.opacity < 1., "it fades in: {coming:?}");
        chat.set_streaming(true);
        assert_eq!(chat.ring_flip, Some(started), "more of the same turn moves nothing");
        chat.ring_flip = long_ago();
        assert_eq!(chat.header_ring(), Some(HeaderRing::SHOWN));
        chat.set_streaming(false);
        let going = chat.header_ring().expect("it goes, not vanishes");
        assert!(going.opacity > 0.9, "{going:?}");
        chat.ring_flip = long_ago();
        assert_eq!(chat.header_ring(), None, "and is gone");
    }

    #[gpui::test]
    fn a_chat_opened_mid_turn_shows_its_ring_without_springing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            (d.requests, d.connected, d.gateway) = (tx, true, Some("gw-1".into()));
            d
        });
        view.update(cx, |d, cx| {
            let opened = Update::Opened("gw-1".into(), Box::new(snapshot("s-run", true)));
            d.receive(opened, None, cx);
            assert!(d.shows(&("gw-1".into(), "s-run".into())));
            assert_eq!(d.chat.header_ring(), Some(HeaderRing::SHOWN));

            let opened = Update::Opened("gw-1".into(), Box::new(snapshot("s-idle", false)));
            d.receive(opened, None, cx);
            assert!(d.shows(&("gw-1".into(), "s-idle".into())));
            assert_eq!(d.chat.header_ring(), None, "between turns: no ring");

            // A turn starting while it is open brings the ring in.
            d.apply_event(SessionEvent::MessageStart { turn_id: None }, cx);
            let coming = d.chat.header_ring().expect("a ring while the turn runs");
            assert!(coming.opacity < 1., "{coming:?}");
        });
    }

    #[gpui::test]
    fn promoted_draft_streams_like_a_normal_chat_and_double_send_is_noop(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            (d.requests, d.connected, d.gateway) = (tx, true, Some("gw-1".into()));
            d
        });
        view.update(cx, |d, cx| {
            // Open an existing chat first so we also verify open_draft clears old transcript.
            d.receive(
                Update::Opened("gw-1".into(), Box::new(snapshot("s-old", false))),
                None,
                cx,
            );
            d.chat.transcript.push_user("old message".into(), &[]);
            assert!(!d.chat.transcript.is_empty());

            d.open_draft(
                Some("default".into()),
                Some("proj-1".into()),
                Some("Nimbus".into()),
                Some("/srv/nimbus".into()),
                cx,
            );
            assert!(d.active_draft.is_some());
            assert!(d.session.is_none());
            assert!(d.chat.transcript.is_empty(), "open_draft must clear old transcript");
            let draft_id = d.active_draft.as_ref().unwrap().id.clone();

            // First submit sends Request::SendDraft; immediate second submit is a no-op.
            d.submit("Hello from draft".into(), cx);
            d.submit("Hello from draft".into(), cx);
            let mut send_draft_count = 0;
            while let Ok(req) = rx.try_recv() {
                if matches!(req, Request::SendDraft { .. }) {
                    send_draft_count += 1;
                }
            }
            assert_eq!(send_draft_count, 1, "double send must send only one SendDraft");

            // DraftCreated persists created_session_id immediately.
            d.receive(
                Update::DraftCreated {
                    draft_id: draft_id.clone(),
                    gateway: "gw-1".into(),
                    session_id: "s-new".into(),
                },
                None,
                cx,
            );
            assert_eq!(
                d.draft_store
                    .get(&draft_id)
                    .and_then(|rec| rec.created_session_id.as_deref()),
                Some("s-new")
            );

            // DraftPromoted wires tabs, transcript, streaming, and AdoptSession.
            d.receive(
                Update::DraftPromoted {
                    draft_id,
                    gateway: "gw-1".into(),
                    snapshot: Box::new(snapshot("s-new", false)),
                    text: "Hello from draft".into(),
                    attachments: Vec::new(),
                },
                None,
                cx,
            );
            assert!(d.active_draft.is_none());
            assert!(d.shows(&("gw-1".into(), "s-new".into())));
            assert!(d.tabs.contains(&("gw-1".into(), "s-new".into())));
            assert!(d.chat.streaming);
            assert!(!d.chat.transcript.is_empty());

            // Live stream events route into the promoted chat like a normal session.
            d.receive(
                Update::Event(
                    "gw-1".into(),
                    "s-new".into(),
                    SessionEvent::MessageComplete {
                        text: Some("Hi there!".into()),
                        status: Some("complete".into()),
                        reasoning: None,
                        error: None,
                        error_surface: None, recoverable: None, failure_reason: None,
                    },
                ),
                None,
                cx,
            );
            assert!(!d.chat.streaming);
        });
    }

    #[gpui::test]
    fn switched_draft_receives_background_upload_and_failure(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        std::fs::write(&file, b"content").unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| Desktop::new(dir.path().to_path_buf(), None, cx));
        view.update(cx, |d, cx| {
            (d.requests, d.connected, d.gateway) = (tx, true, Some("gw-1".into()));
            d.open_draft(None, None, None, None, cx);
            let id = d.chat.id.clone();
            d.attach_paths(&[file.clone()], cx);
            d.submit("Keep".into(), cx);
            let disk = crate::draft_store::DraftStore::load(
                Some(dir.path().join("local-drafts-v1.json")), crate::draft_store::now_secs(),
            );
            let saved = disk.get(&id).unwrap();
            assert_eq!(saved.text, "Keep");
            assert_eq!(saved.attachments, vec![file]);
            assert_eq!(saved.create_request_id, d.active_draft.as_ref().unwrap().create_request_id);
            d.receive(Update::Opened("gw-1".into(), Box::new(snapshot("other", false))), None, cx);
            d.receive(Update::DraftCreated {
                draft_id: id.clone(), gateway: "gw-1".into(), session_id: "created".into(),
            }, None, cx);
            d.receive(Update::DraftAttachmentsUploaded {
                draft_id: id.clone(), references: vec!["ref".into()], files: vec![], notes: vec![],
            }, None, cx);
            d.receive(Update::DraftFailed {
                draft_id: id.clone(), session_id: Some("created".into()),
                step: hermes_core::design::DraftSendStep::Submit, message: "timeout".into(),
            }, None, cx);
            assert!(d.shows(&("gw-1".into(), "other".into())));
            d.reopen_draft(&id, cx);
            let draft = d.active_draft.as_ref().unwrap();
            assert_eq!(draft.created_session_id.as_deref(), Some("created"));
            assert!(!draft.retry_plan().unwrap().needs_upload);
            assert_eq!(draft.uploaded_batch.as_ref().unwrap().prompt("new").unwrap(), "ref\n\nnew");
            assert_eq!(d.composer.read(cx).content, "Keep");
            assert!(!d.composer.read(cx).read_only);
            d.composer.update(cx, |input, cx| input.restore_draft("Edited".into(), cx));
            d.show_gateway("gw-2".into(), cx);
            assert!(d.active_draft.is_none());
            assert_eq!(d.draft_store.get(&id).unwrap().text, "Edited");
            assert_eq!(d.draft_store.get(&id).unwrap().gateway, "gw-1");
        });
    }

    #[gpui::test]
    fn switching_chats_leaves_active_draft_and_saves_non_empty(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            (d.requests, d.connected, d.gateway) = (tx, true, Some("gw-1".into()));
            d
        });
        view.update(cx, |d, cx| {
            d.open_draft(None, None, None, None, cx);
            let draft_id = d.active_draft.as_ref().unwrap().id.clone();
            d.composer
                .update(cx, |input, cx| input.restore_draft("Keep me".into(), cx));

            d.open_chat("s-existing".into(), "default".into(), cx);
            assert!(d.active_draft.is_none(), "opening another chat must leave active draft");
            assert_eq!(
                d.draft_store.get(&draft_id).map(|rec| rec.text.as_str()),
                Some("Keep me")
            );
        });
    }

    #[gpui::test]
    fn sign_out_during_dial_clears_busy_so_later_sign_in_connects(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            d.requests = tx;
            d
        });
        let mut signed_in: GatewayConfig = serde_json::from_value(serde_json::json!({
            "id": "gw-pw", "name": "Lab", "endpoint": "https://lab.example/api/ws",
            "operator_name": "Ana", "is_active": true, "mode": "remote",
            "credential_kind": "password", "auth_username": "alice"
        })).unwrap();
        signed_in.has_auth_token = true;
        let mut signed_out = signed_in.clone();
        signed_out.has_auth_token = false;

        view.update(cx, |d, cx| {
            d.receive(Update::Gateways(vec![signed_in.clone()]), None, cx);
            assert!(d.busy && !d.can_switch());
            assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|r| matches!(r, Request::Connect { id, force: false } if id == "gw-pw")));
            d.receive(Update::RegistryChanged(vec![signed_out]), None, cx);
            d.receive(Update::Connection("gw-pw".into(), ConnectionStatus::Disconnected), None, cx);
            assert!(!d.busy && d.can_switch());
            d.receive(Update::RegistryChanged(vec![signed_in]), None, cx);
            d.settings.update(cx, |_, cx| cx.emit(settings::Event::Connect("gw-pw".into())));
        });
        cx.run_until_parked();
        assert!(
            std::iter::from_fn(|| rx.try_recv().ok()).any(|r| matches!(r, Request::Connect { id, force: true } if id == "gw-pw")),
            "post-sign-in Event::Connect must not be discarded by stale busy state"
        );
    }
}
