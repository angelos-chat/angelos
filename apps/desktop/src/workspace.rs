use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Render,
    SharedString, Subscription, Window, div, prelude::*, px,
};
use hermes_core::{
    DiffGutterMark, HermesClient, confirmation_text, diff_gutter_marks, file_has_lossy_utf8,
    file_is_editable, process_display_status, process_formatted_duration, process_is_running,
    workspace::{FsListing, FsTextFile, ReviewList},
    workspace_relative_path,
};
use tokio::sync::mpsc::UnboundedSender;

pub use crate::preview_model::PreviewContext;
use crate::{
    background_work::{self, Panel},
    code_view::{CodeView, CodeViewEvent},
    composer::Composer,
    gateway::Request,
    markdown,
    preview_model::{ChatKey, PreviewProvenance, is_previewable_card_file},
    preview_pane::{PreviewPane, PreviewPaneEvent},
    theme,
    workspace_scope::{self, ProjectScope, Tab},
};

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_request_id() -> u64 {
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub gateway: String,
    pub session: String,
    pub profile: String,
    /// The project folder Files and Changes read; `None` outside a project, where only
    /// Processes shows.
    pub root: Option<String>,
}

pub enum WorkspaceEvent {
    ClosePane,
    PreviewActivated,
    /// The Processes tab wants the shown chat's background work read, or acted on. Its lists
    /// are the chat's own (`background_work`), shared with the bar over the composer.
    Background {
        /// `(gateway, session)`.
        chat: (String, String),
        ask: BackgroundAsk,
    },
}

pub enum BackgroundAsk {
    Refresh,
    /// A confirmed action.
    Act(background_work::Work),
}

#[derive(Clone)]
pub enum Work {
    List(String),
    Read(String),
    Save {
        path: String,
        original: String,
        text: String,
    },
    Review,
    Diff {
        path: String,
        staged: bool,
    },
    Gutter(String),
}

pub enum Data {
    Listing(FsListing),
    File(FsTextFile),
    Saved(FsTextFile),
    Review(ReviewList),
    Diff { path: String, text: String },
    Gutter { path: String, marks: Vec<DiffGutterMark> },
}

pub async fn perform(client: &HermesClient, target: Target, work: Work) -> Result<Data, String> {
    let Target {
        gateway,
        session,
        profile,
        root,
    } = target;
    let profile = Some(profile);
    let session = Some(session);
    let error = |error: hermes_core::HermesError| error.to_string();
    // Files and Changes read only inside the chat's project folder.
    let Some(root) = root else {
        return Err("Files and Changes show only for a chat in a project.".into());
    };
    match work {
        Work::List(path) => client
            .fs_list(gateway, profile, root, path)
            .await
            .map(Data::Listing)
            .map_err(error),
        Work::Read(path) => client
            .fs_read_text(gateway, profile, session, root, path)
            .await
            .map(Data::File)
            .map_err(error),
        Work::Save {
            path,
            original,
            text,
        } => {
            let file = client
                .fs_read_text(
                    gateway.clone(),
                    profile.clone(),
                    session.clone(),
                    root.clone(),
                    path.clone(),
                )
                .await
                .map_err(error)?;
            if !file_is_editable(file.clone()) || file.text != original {
                return Err("This file changed on the gateway. Reopen it before saving.".into());
            }
            let saved = client
                .fs_write_text(
                    gateway.clone(),
                    profile.clone(),
                    session.clone(),
                    root.clone(),
                    path.clone(),
                    text.clone(),
                )
                .await
                .map_err(error)?;
            if !saved.ok {
                return Err("The gateway did not save the file.".into());
            }
            Ok(Data::Saved(FsTextFile {
                text,
                byte_size: saved.byte_size,
                ..file
            }))
        }
        Work::Review => {
            let repo_root = resolve_git_root(client, &gateway, &profile, &root).await?;
            client
                .git_review_list(gateway, profile, repo_root, "uncommitted".into())
                .await
                .map(Data::Review)
                .map_err(error)
        }
        Work::Diff { path, staged } => {
            let repo_root = resolve_git_root(client, &gateway, &profile, &root).await?;
            let text = client
                .git_review_diff(
                    gateway,
                    profile,
                    repo_root,
                    path.clone(),
                    "uncommitted".into(),
                    staged,
                )
                .await
                .map_err(error)?;
            Ok(Data::Diff { path, text })
        }
        Work::Gutter(path) => {
            let repo_root = resolve_git_root(client, &gateway, &profile, &root).await?;
            let Some(rel) = workspace_relative_path(repo_root.clone(), path.clone()).filter(|r| !r.is_empty()) else {
                return Ok(Data::Gutter { path, marks: Vec::new() });
            };
            let review = client.git_review_list(gateway.clone(), profile.clone(), repo_root.clone(), "uncommitted".into()).await.map_err(error)?;
            let staged = if review.files.iter().any(|f| f.path == rel && !f.staged) {
                false
            } else if review.files.iter().any(|f| f.path == rel && f.staged) {
                true
            } else {
                return Ok(Data::Gutter { path, marks: Vec::new() });
            };
            let diff = client.git_review_diff(gateway, profile, repo_root, rel, "uncommitted".into(), staged).await.map_err(error)?;
            let marks = tokio::task::spawn_blocking(move || diff_gutter_marks(diff)).await.unwrap_or_default();
            Ok(Data::Gutter { path, marks })
        }
    }
}

/// Resolves the enclosing Git repository root for `root` so Changes/Diff work when a session's
/// working directory is a subdirectory inside a repository. Falls back to `root` only if the
/// gateway does not support `fs_git_root`.
async fn resolve_git_root(
    client: &HermesClient,
    gateway: &str,
    profile: &Option<String>,
    root: &str,
) -> Result<String, String> {
    match client
        .fs_git_root(gateway.to_owned(), profile.clone(), root.to_owned())
        .await
    {
        Ok(Some(git_root)) if !git_root.trim().is_empty() => Ok(git_root),
        Ok(_) => Err("This folder is not inside a Git repository.".into()),
        Err(_) => Ok(root.to_owned()),
    }
}

struct OpenFile {
    file: FsTextFile,
    viewer: Option<Entity<CodeView>>,
    editor: Option<Entity<Composer>>,
    _sub: Option<Subscription>,
}

pub struct Workspace {
    requests: UnboundedSender<Request>,
    target: Option<Target>,
    /// The chat's stored project; `None` hides Files and Changes.
    project: Option<ProjectScope>,
    /// The owner's tab: shown while the chat is in a project, kept while it is not.
    tab: Tab,
    listing: Option<FsListing>,
    file: Option<OpenFile>,
    changes: Option<ReviewList>,
    diff: Option<(String, Entity<CodeView>)>,
    /// Background open-file diff gutter lookup `(request_id, doc_rev)` isolated from `busy`/`id`.
    gutter_request: Option<(u64, u64)>,
    /// The shown chat's background work, as `Desktop` keeps it.
    background: Panel,
    /// The action waiting for the owner's yes.
    confirm: Option<background_work::Work>,
    busy: bool,
    id: u64,
    notice: String,
    pane_visible: bool,
    window_active: bool,
    viewport_width: f32,
    preview: Entity<PreviewPane>,
    _preview_sub: Subscription,
    focus_handle: FocusHandle,
    focus_viewer: bool,
    _focus_lost: Option<Subscription>,
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

impl Workspace {
    pub fn new(
        requests: UnboundedSender<Request>,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> Self {
        let preview = cx.new(|cx| PreviewPane::new(requests.clone(), window, cx));
        let preview_sub = cx.subscribe(&preview, |_, _, event: &PreviewPaneEvent, cx| match event {
            PreviewPaneEvent::ClosePane => cx.emit(WorkspaceEvent::ClosePane),
        });
        Self {
            requests,
            target: None,
            project: None,
            tab: Tab::Files,
            listing: None,
            file: None,
            changes: None,
            diff: None,
            gutter_request: None,
            background: Panel::default(),
            confirm: None,
            busy: false,
            id: 0,
            notice: String::new(),
            pane_visible: false,
            window_active: window.map_or(true, |w| w.is_window_active()),
            viewport_width: 1080.,
            preview,
            _preview_sub: preview_sub,
            focus_handle: cx.focus_handle(),
            focus_viewer: false,
            _focus_lost: None,
        }
    }

    pub fn is_preview_active(&self) -> bool {
        self.tab == Tab::Preview
    }

    pub fn active_code_view(&self, cx: &gpui::App) -> Option<Entity<CodeView>> {
        if self.tab == Tab::Preview { return self.preview.read(cx).active_code_view(); }
        match self.shown_tab() {
            Tab::Files => self.file.as_ref().and_then(|f| f.editor.is_none().then(|| f.viewer.clone()).flatten()),
            Tab::Changes => self.diff.as_ref().map(|(_, v)| v.clone()),
            Tab::Processes | Tab::Preview => None,
        }
    }

    pub fn set_viewport_width(&mut self, width: f32) {
        self.viewport_width = width;
    }

    /// Follows the shown chat (`chat`, without a root) and its stored project. The root is
    /// chosen here: the project folder shown already while the project still lists it, else
    /// the folder holding the chat's `cwd`, else the project's primary; outside a project, none.
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        chat: Option<Target>,
        project: Option<ProjectScope>,
        cwd: Option<&str>,
        preview_ctx: Option<PreviewContext>,
        pane_visible: bool,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        self.pane_visible = pane_visible;
        self.window_active = window_active;
        let preview_visible = pane_visible && self.tab == Tab::Preview;
        self.preview.update(cx, |preview, cx| {
            preview.sync(preview_ctx, preview_visible, window_active, cx)
        });
        let same_chat = match (&self.target, &chat) {
            (Some(shown), Some(chat)) => {
                (&shown.gateway, &shown.session, &shown.profile)
                    == (&chat.gateway, &chat.session, &chat.profile)
            }
            _ => false,
        };
        let previous = self
            .project
            .as_ref()
            .zip(
                self.target
                    .as_ref()
                    .and_then(|target| target.root.as_deref()),
            )
            .filter(|_| same_chat)
            .map(|(project, root)| (project.id.as_str(), root));
        let root = workspace_scope::next_folder(previous, project.as_ref(), cwd);
        let target = chat.map(|chat| Target { root, ..chat });
        if self.target == target {
            // A rename, or a change to a folder not shown: only the names move.
            if self.project != project {
                self.project = project;
            }
            cx.notify();
            return;
        }
        self.target = target;
        self.project = project;
        self.clear();
        self.background = Panel::default();
        self.confirm = None;
        if self.tab != Tab::Preview {
            self.reload(cx);
        }
        cx.notify();
    }

    pub fn set_visibility(
        &mut self,
        pane_visible: bool,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        self.pane_visible = pane_visible;
        self.window_active = window_active;
        let preview_visible = pane_visible && self.tab == Tab::Preview;
        self.preview.update(cx, |preview, cx| {
            preview.set_visibility(preview_visible, window_active, cx)
        });
    }

    /// Opens or focuses a Preview tab for `key`. When `reveal` is true, switches the rail to
    /// `Tab::Preview`. Never steals focus when `reveal` is false (background chats).
    #[allow(clippy::too_many_arguments)]
    pub fn open_preview_for_chat(
        &mut self,
        key: ChatKey,
        raw: &str,
        label: Option<&str>,
        provenance: PreviewProvenance,
        ctx: PreviewContext,
        reveal: bool,
        cx: &mut Context<Self>,
    ) {
        if reveal {
            self.tab = Tab::Preview;
        }
        let preview_visible = self.pane_visible && self.tab == Tab::Preview;
        self.preview.update(cx, |preview, cx| {
            preview.open_for_chat(key, raw, label, provenance, ctx, reveal, preview_visible, cx);
        });
        cx.notify();
    }

    pub fn close_preview_matching(
        &mut self,
        key: &ChatKey,
        matching_url: &str,
        cx: &mut Context<Self>,
    ) {
        self.preview
            .update(cx, |preview, cx| preview.close_matching(key, matching_url, cx));
    }

    /// The Preview tab a composer chip for `raw` would close: `key`'s shown tab, when it is that.
    pub fn preview_tab_showing(
        &self,
        key: &ChatKey,
        raw: &str,
        provenance: PreviewProvenance,
        cx: &gpui::App,
    ) -> Option<u64> {
        self.preview.read(cx).tab_showing(key, raw, provenance)
    }

    pub fn close_preview_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.preview
            .update(cx, |preview, cx| preview.close_tab(tab_id, cx));
        cx.notify();
    }

    pub fn drop_gateway_previews(&mut self, gateway: &str, cx: &mut Context<Self>) {
        self.preview
            .update(cx, |preview, cx| preview.drop_gateway(gateway, cx));
    }

    pub fn drop_chat_previews(&mut self, key: &ChatKey, cx: &mut Context<Self>) {
        self.preview
            .update(cx, |preview, cx| preview.drop_chat(key, cx));
    }

    pub fn invalidate_gateway_preview_forwards(&mut self, gateway: &str, cx: &mut Context<Self>) {
        self.preview
            .update(cx, |preview, cx| preview.invalidate_gateway_forwards(gateway, cx));
    }

    pub fn teardown_all_previews(&mut self, cx: &mut Context<Self>) {
        self.preview.update(cx, |preview, _| preview.teardown_all());
    }

    pub fn reconcile_preview_watch(&mut self, cx: &mut Context<Self>) {
        self.preview
            .update(cx, |preview, cx| preview.reconcile_watch(cx));
    }

    /// Drops what the rail read, and any answer still on its way.
    fn clear(&mut self) {
        self.id = next_request_id();
        self.busy = false;
        self.listing = None;
        self.file = None;
        self.changes = None;
        self.diff = None;
        self.gutter_request = None;
        self.focus_viewer = false;
        self.notice.clear();
    }

    fn shown_tab(&self) -> Tab {
        Tab::shown(self.tab, self.project.is_some())
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.tab == Tab::Preview {
            self.preview
                .update(cx, |preview, cx| preview.reload_selected(cx));
            return;
        }
        let Some(target) = &self.target else {
            cx.notify();
            return;
        };
        let request = match (self.shown_tab(), &target.root) {
            (Tab::Files, Some(root)) => {
                if let Some(open) = self.file.as_ref().filter(|f| f.editor.is_none()) {
                    Work::Read(open.file.path.clone())
                } else {
                    Work::List(
                        self.listing
                            .as_ref()
                            .map(|listing| listing.path.clone())
                            .unwrap_or_else(|| root.clone()),
                    )
                }
            }
            (Tab::Changes, Some(_)) => Work::Review,
            (Tab::Processes, _) => {
                self.ask_background(BackgroundAsk::Refresh, cx);
                return;
            }
            (Tab::Files | Tab::Changes, None) => {
                cx.notify();
                return;
            }
            (Tab::Preview, _) => return,
        };
        self.request(request, cx);
    }

    fn request(&mut self, work: Work, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        let id = next_request_id();
        if self
            .requests
            .send(Request::Workspace { id, target, work })
            .is_ok()
        {
            self.id = id;
            self.busy = true;
            self.notice.clear();
        } else {
            self.notice = "The gateway worker stopped.".into();
        }
        cx.notify();
    }

    fn request_gutter(&mut self, path: String, doc_rev: u64) {
        let Some(target) = self.target.clone() else { return; };
        let id = next_request_id();
        if self.requests.send(Request::Workspace { id, target, work: Work::Gutter(path) }).is_ok() {
            self.gutter_request = Some((id, doc_rev));
        }
    }

    pub fn received(&mut self, id: u64, result: Result<Data, String>, cx: &mut Context<Self>) {
        let Some(result) = self.preview.update(cx, |preview, cx| preview.try_receive_source(id, result, cx)) else {
            return;
        };
        if self.gutter_request.is_some_and(|(gid, _)| gid == id) {
            let Some((_, doc_rev)) = self.gutter_request.take() else { return; };
            if let Ok(Data::Gutter { path, marks }) = result
                && let Some(open) = &self.file
                && open.file.path == path
                && let Some(viewer) = &open.viewer
            {
                viewer.update(cx, |v, cx| v.apply_gutter(doc_rev, &marks, cx));
            }
            return;
        }
        if self.id != id { return; }
        self.busy = false;
        match result {
            Ok(Data::Listing(listing)) => {
                self.notice = listing.error.clone().unwrap_or_default();
                self.file = None;
                self.gutter_request = None;
                self.listing = Some(listing);
            }
            Ok(Data::File(file)) => self.show_file(file, cx),
            Ok(Data::Saved(file)) => { self.show_file(file, cx); self.notice = "File saved.".into(); }
            Ok(Data::Review(changes)) => { self.changes = Some(changes); self.diff = None; }
            Ok(Data::Diff { path, text }) => {
                let viewer = cx.new(|cx| CodeView::new_diff(text, cx));
                self.diff = Some((path, viewer));
                self.focus_viewer = true;
            }
            Ok(Data::Gutter { .. }) => {}
            Err(error) => self.notice = error,
        }
        cx.notify();
    }

    fn show_file(&mut self, file: FsTextFile, cx: &mut Context<Self>) {
        self.gutter_request = None;
        if file.binary {
            self.file = Some(OpenFile { file, viewer: None, editor: None, _sub: None });
            return;
        }
        let (editable, lossy) = (file_is_editable(file.clone()), file_has_lossy_utf8(file.clone()));
        let (path, text, lang, truncated) = (file.path.clone(), file.text.clone(), Some(file.language.clone()), file.truncated);
        let viewer = cx.new(|cx| CodeView::new_file(path.clone(), text, lang, truncated, lossy, editable, cx));
        let doc_rev = viewer.read(cx).doc_rev();
        let sub = cx.subscribe(&viewer, |this, _, event: &CodeViewEvent, cx| match event {
            CodeViewEvent::EditRequested => this.begin_edit(cx),
        });
        self.file = Some(OpenFile { file, viewer: Some(viewer), editor: None, _sub: Some(sub) });
        self.focus_viewer = true;
        self.request_gutter(path, doc_rev);
    }

    fn begin_edit(&mut self, cx: &mut Context<Self>) {
        if self.busy { return; }
        let Some(open) = &mut self.file else { return; };
        if open.editor.is_some() || !file_is_editable(open.file.clone()) { return; }
        let text = open.file.text.clone();
        open.editor = Some(cx.new(|cx| {
            let mut editor = Composer::new(cx);
            editor.submit_enabled = false;
            editor.set_placeholder("File contents");
            editor.restore_draft(text, cx);
            editor
        }));
        cx.notify();
    }

    /// Whether the Processes tab shows a chat.
    pub fn shows_processes(&self) -> bool {
        self.target.is_some() && self.tab != Tab::Preview && self.shown_tab() == Tab::Processes
    }

    /// Turns to Processes (the bar over the composer was clicked).
    pub fn show_processes(&mut self, cx: &mut Context<Self>) {
        self.choose_tab(Tab::Processes, cx);
    }

    /// The shown chat's background work moved.
    pub fn set_background(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if self.background == panel {
            return;
        }
        // What the question was about is gone (killed elsewhere, finished): drop the question.
        if self
            .confirm
            .as_ref()
            .is_some_and(|work| panel.confirmation(work).is_none())
        {
            self.confirm = None;
        }
        self.background = panel;
        cx.notify();
    }

    fn ask_background(&mut self, ask: BackgroundAsk, cx: &mut Context<Self>) {
        let Some(target) = &self.target else {
            return;
        };
        let chat = (target.gateway.clone(), target.session.clone());
        cx.emit(WorkspaceEvent::Background { chat, ask });
    }

    fn choose_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = Tab::chosen(self.tab, tab, self.project.is_some());
        let preview_visible = self.pane_visible && self.tab == Tab::Preview;
        let window_active = self.window_active;
        self.preview.update(cx, |preview, cx| {
            preview.set_visibility(preview_visible, window_active, cx)
        });
        if self.tab == Tab::Preview {
            cx.emit(WorkspaceEvent::PreviewActivated);
        } else {
            self.reload(cx);
        }
        cx.notify();
    }

    pub fn markdown_document(&self, token: &str, cx: &gpui::App) -> Option<String> {
        self.preview.read(cx).markdown_document(token).map(str::to_owned)
    }

    fn open_file_in_preview(&mut self, path: String, cx: &mut Context<Self>) {
        self.tab = Tab::Preview;
        let preview_visible = self.pane_visible;
        self.preview.update(cx, |preview, cx| {
            preview.open_current_file(&path, preview_visible, cx);
        });
        cx.emit(WorkspaceEvent::PreviewActivated);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_activate_preview(&mut self, file: Option<&str>, cx: &mut Context<Self>) {
        if let Some(p) = file { self.open_file_in_preview(p.into(), cx); } else { self.choose_tab(Tab::Preview, cx); }
    }

    /// Shows another of the project's folders in Files and Changes.
    fn choose_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        let Some(target) = &mut self.target else {
            return;
        };
        if target.root.as_ref() == Some(&folder) {
            return;
        }
        target.root = Some(folder);
        self.clear();
        self.reload(cx);
    }

    fn files(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = !self.busy;
        let has_preview_ctx = self.preview.read(cx).has_context();
        if let Some(open) = &self.file {
            let file = &open.file;
            let previewable = is_previewable_card_file(&file.path) && has_preview_ctx;
            let preview_path = file.path.clone();
            let editing = open.editor.is_some();
            let body = if let Some(editor) = &open.editor {
                editor.clone().into_any_element()
            } else if let Some(viewer) = &open.viewer {
                viewer.clone().into_any_element()
            } else {
                div().text_sm().child("Binary file").into_any_element()
            };
            return div()
                .when(!editing && open.viewer.is_some(), |col| col.flex_1().min_h_0())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(link("back", "Back to folder", enabled).when(enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.file = None;
                                this.gutter_request = None;
                                cx.notify();
                            }))
                        }))
                        .when(previewable, |bar| {
                            bar.child(
                                link("files-open-preview", "Open in Preview", true)
                                    .text_color(theme::accent())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_file_in_preview(preview_path.clone(), cx);
                                    })),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .child(file.path.clone()),
                )
                .child(body)
                .when(editing, |area| {
                    area.child(
                        div()
                            .flex()
                            .gap_2()
                            .child(link("cancel-edit", "Cancel", enabled).when(enabled, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(open) = &mut this.file {
                                        open.editor = None;
                                    }
                                    cx.notify();
                                }))
                            }))
                            .child(link("save-file", "Save file", enabled).when(enabled, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(open) = &this.file
                                        && let Some(editor) = &open.editor
                                    {
                                        this.request(
                                            Work::Save {
                                                path: open.file.path.clone(),
                                                original: open.file.text.clone(),
                                                text: editor.read(cx).content.clone(),
                                            },
                                            cx,
                                        );
                                    }
                                }))
                            })),
                    )
                })
                .into_any_element();
        }
        let Some(listing) = &self.listing else {
            return div().into_any_element();
        };
        let parent = listing
            .path
            .rsplit_once('/')
            .map(|(parent, _)| if parent.is_empty() { "/" } else { parent })
            .unwrap_or("/");
        let can_up = self
            .target
            .as_ref()
            .and_then(|target| target.root.as_deref())
            .is_some_and(|root| root.trim_end_matches('/') != listing.path.trim_end_matches('/'));
        let elements = listing
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let work = if entry.is_directory {
                    Work::List(entry.path.clone())
                } else {
                    Work::Read(entry.path.clone())
                };
                let can_preview =
                    !entry.is_directory && has_preview_ctx && is_previewable_card_file(&entry.path);
                let preview_path = entry.path.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(request_link(
                            ("workspace-entry", index),
                            if entry.is_directory {
                                format!("{}/", entry.name)
                            } else {
                                entry.name.clone()
                            },
                            enabled,
                            work,
                            cx,
                        )),
                    )
                    .when(can_preview, |row| {
                        row.child(
                            link(("workspace-preview", index), "Preview", true)
                                .text_xs()
                                .text_color(theme::accent())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_file_in_preview(preview_path.clone(), cx);
                                })),
                        )
                    })
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .text_color(theme::muted())
                    .child(listing.path.clone()),
            )
            .when(can_up, |area| {
                area.child(request_link(
                    "go-up",
                    "Parent folder",
                    enabled,
                    Work::List(parent.into()),
                    cx,
                ))
            })
            .when(
                listing.entries.is_empty() && listing.error.is_none(),
                |area| area.child("Empty folder"),
            )
            .children(elements)
            .into_any_element()
    }

    fn review(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some((path, viewer)) = &self.diff {
            return div().flex_1().min_h_0().flex().flex_col().gap_2()
                .child(div().flex_none().child(link("back-diff", "Back to changes", true).on_click(cx.listener(|this, _, _, cx| {
                    this.diff = None;
                    cx.notify();
                }))))
                .child(div().flex_none().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(path.clone()))
                .child(viewer.clone())
                .into_any_element();
        }
        let files = self
            .changes
            .iter()
            .flat_map(|changes| &changes.files)
            .enumerate()
            .map(|(index, file)| {
                let state = if file.staged {
                    "staged"
                } else {
                    "working tree"
                };
                request_link(
                    ("changed-file", index),
                    format!(
                        "{}  {} · +{} −{} · {state}",
                        file.status, file.path, file.added, file.removed
                    ),
                    !self.busy,
                    Work::Diff {
                        path: file.path.clone(),
                        staged: file.staged,
                    },
                    cx,
                )
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(self.changes.is_some() && files.is_empty(), |area| {
                area.child("No uncommitted changes.")
            })
            .children(files)
            .into_any_element()
    }

    /// The chat's subagents and processes, with what the phones offer on them: Stop a subagent,
    /// Kill a process, Stop all, each after the core's question (`confirmation_text`).
    fn processes(&self, cx: &mut Context<Self>) -> AnyElement {
        let panel = &self.background;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0., |since| since.as_secs_f64());
        let running = panel.running_processes();
        let kind = self
            .confirm
            .as_ref()
            .and_then(|work| panel.confirmation(work));
        // The other actions wait while a question is open.
        let asking = kind.is_some();
        let question = kind.map(|kind| {
            let text = confirmation_text(kind);
            div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .bg(theme::danger_soft())
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(text.heading))
                .child(text.message)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button_link("process-cancel", "Cancel").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.confirm = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            button_link("process-confirm", text.confirm_label)
                                .text_color(theme::danger())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(work) = this.confirm.take() {
                                        this.ask_background(BackgroundAsk::Act(work), cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });
        let said = panel.said.as_ref().map(|said| {
            div()
                .text_sm()
                .text_color(match said {
                    background_work::Said::Notice(_) => theme::muted(),
                    background_work::Said::Error(_) => theme::danger(),
                })
                .child(said.text().to_owned())
        });
        let subagents = panel
            .subagents
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let work = background_work::Work::Interrupt {
                    subagent_id: row.id.clone(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(theme::busy_ring(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().child(row.goal.clone()))
                            .child(div().text_xs().text_color(theme::muted()).truncate().child(
                                match &row.current_tool {
                                    Some(tool) => format!("{} · {tool}", row.status),
                                    None => row.status.clone(),
                                },
                            )),
                    )
                    .child(self.action_link(("subagent-stop", index), "Stop", work, asking, cx))
            })
            .collect::<Vec<_>>();
        let processes = panel
            .processes
            .iter()
            .flatten()
            .enumerate()
            .map(|(index, process)| {
                let title = format!("{} · {}", process.status, process.command);
                let live = process_is_running(process.clone());
                let status = match process_formatted_duration(process.clone(), now) {
                    Some(duration) => {
                        format!("{} · {duration}", process_display_status(process.clone()))
                    }
                    None => process_display_status(process.clone()),
                };
                let work = background_work::Work::Kill {
                    process_id: process.process_id.clone(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(live, |block| {
                        block.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().text_xs().text_color(theme::muted()).child(status))
                                .child(self.action_link(
                                    ("process-kill", index),
                                    "Kill",
                                    work,
                                    asking,
                                    cx,
                                )),
                        )
                    })
                    .child(markdown::code_block(
                        ("process-output", index),
                        title.into(),
                        process.output_tail.clone().into(),
                        crate::select::At {
                            scope: "workspace".into(),
                            block: (2 + index, 0),
                        },
                    ))
            })
            .collect::<Vec<_>>();
        let nothing = panel.processes.as_ref().is_some_and(Vec::is_empty)
            && panel.subagents.is_empty()
            && !panel.reading;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(panel.summary.clone(), |area, summary| {
                area.child(div().text_sm().text_color(theme::muted()).child(summary))
            })
            .children(question)
            .children(said)
            .when(!panel.subagents.is_empty(), |area| {
                area.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::muted())
                        .child("Subagents"),
                )
                .children(subagents)
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::muted())
                            .child("Processes"),
                    )
                    .when(running > 0, |header| {
                        header.child(self.action_link(
                            "process-stop-all",
                            "Stop all",
                            background_work::Work::StopAll,
                            asking,
                            cx,
                        ))
                    }),
            )
            .when(panel.processes.is_none() && panel.reading, |area| {
                area.child(div().text_sm().text_color(theme::muted()).child("Loading…"))
            })
            .when_some(panel.failed.clone(), |area, failed| {
                area.child(div().text_sm().text_color(theme::danger()).child(failed))
            })
            .when(nothing, |area| area.child("No background processes."))
            .children(processes)
            .into_any_element()
    }

    /// Kill, Stop all or Stop: asks first. Off while another question is open.
    fn action_link(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        work: background_work::Work,
        asking: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = !asking;
        link(id, label, enabled).text_xs().when(enabled, |b| {
            b.text_color(theme::danger())
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_1().border_color(theme::accent()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.confirm = Some(work.clone());
                    cx.notify();
                }))
        })
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._focus_lost.is_none() {
            self._focus_lost = Some(cx.on_focus_lost(window, |this, window, cx| {
                if window.focus_lost_restore_target(cx).as_ref() == Some(&this.focus_handle) {
                    let target = this.active_code_view(cx).map(|v| v.read(cx).focus_handle(cx)).unwrap_or_else(|| this.focus_handle.clone());
                    window.focus(&target, cx);
                    cx.notify();
                }
            }));
        }
        if self.focus_viewer {
            self.focus_viewer = false;
            if let Some(viewer) = self.active_code_view(cx) {
                window.focus(&viewer.read(cx).focus_handle(cx), cx);
            }
        }
        let is_preview = self.tab == Tab::Preview;
        let busy = self.busy;
        let shown = self.shown_tab();
        // Files and Changes only for a chat in a project: never the gateway host's other folders.
        let tabs = Tab::offered(self.project.is_some())
            .iter()
            .map(|&tab| {
                let (id, title) = match tab {
                    Tab::Files => ("files", "Files"),
                    Tab::Changes => ("changes", "Changes"),
                    Tab::Processes => ("processes", "Processes"),
                    Tab::Preview => ("preview", "Preview"),
                };
                let enabled = tab == Tab::Preview || !busy;
                link(id, title, enabled)
                    .when(shown == tab, |b| {
                        b.bg(theme::selected()).font_weight(FontWeight::MEDIUM)
                    })
                    .when(enabled, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| this.choose_tab(tab, cx)))
                    })
            })
            .collect::<Vec<_>>();
        // The project's name, and its folders to choose from when it has more than one.
        let folders = self
            .project
            .as_ref()
            .filter(|_| matches!(shown, Tab::Files | Tab::Changes))
            .map(|project| {
                let root = self.target.as_ref().and_then(|target| target.root.clone());
                let labels = workspace_scope::folder_labels(&project.folders);
                let choices = project
                    .folders
                    .iter()
                    .zip(labels)
                    .enumerate()
                    .map(|(index, (folder, label))| {
                        let folder = folder.clone();
                        link(("workspace-folder", index), label, !busy)
                            .when(root.as_ref() == Some(&folder), |b| {
                                b.bg(crate::theme::selected())
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .when(!busy, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_folder(folder.clone(), cx)
                                }))
                            })
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(crate::theme::muted())
                            .child(project.name.clone()),
                    )
                    .when(choices.len() > 1, |area| {
                        area.child(div().flex().flex_wrap().gap_1().children(choices))
                    })
            });
        let body: AnyElement = if is_preview {
            self.preview.clone().into_any_element()
        } else {
            let inner = if self.target.is_none() {
                div()
                    .text_sm()
                    .child("Open a chat to see its workspace.")
                    .into_any_element()
            } else {
                match shown {
                    Tab::Files => self.files(cx),
                    Tab::Changes => self.review(cx),
                    Tab::Processes => self.processes(cx),
                    Tab::Preview => unreachable!(),
                }
            };
            if matches!(shown, Tab::Files | Tab::Changes) && self.active_code_view(cx).is_some() {
                div().flex_1().min_h_0().flex().flex_col().child(inner).into_any_element()
            } else {
                div().id("workspace-body-scroll").flex_1().min_h_0().overflow_y_scroll().child(inner).into_any_element()
            }
        };

        let width = if is_preview {
            let max_room = (self.viewport_width - 360.).max(340.);
            (self.viewport_width * 0.44).clamp(420., 680.).min(max_room)
        } else {
            340.
        };

        div()
            .id("workspace-rail")
            .track_focus(&self.focus_handle)
            .w(px(width))
            .flex_none()
            .h_full()
            .p_3()
            .border_l_1()
            .border_color(theme::border())
            .bg(theme::surface_alt())
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Workspace"))
                    .when(!is_preview, |header| {
                        header.child(
                            link(
                                "workspace-refresh",
                                "Refresh",
                                !self.busy && self.target.is_some(),
                            )
                            .when(!self.busy && self.target.is_some(), |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
                            }),
                        )
                    }),
            )
            .child(div().flex_none().flex().flex_wrap().gap_1().children(tabs))
            .children(folders)
            .when(!is_preview && (self.busy || !self.notice.is_empty()), |rail| {
                rail.child(
                    div()
                        .flex_none()
                        .text_sm()
                        .text_color(theme::muted())
                        .child(if self.busy {
                            "Loading…".into()
                        } else {
                            self.notice.clone()
                        }),
                )
            })
            .child(body)
    }
}

fn link(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .rounded_md()
        .px_2()
        .py_1()
        .text_sm()
        .when(enabled, |b| {
            b.cursor_pointer().hover(|b| b.bg(theme::hover()))
        })
        .when(!enabled, |b| b.text_color(theme::muted()))
        .child(label.into())
}

/// A focusable text button (the question's answers).
fn button_link(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    link(id, label, true)
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .focus_visible(|style| style.border_1().border_color(theme::accent()))
}

fn request_link(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    work: Work,
    cx: &mut Context<Workspace>,
) -> gpui::Stateful<gpui::Div> {
    link(id, label, enabled).when(enabled, |b| {
        b.on_click(cx.listener(move |this, _, _, cx| this.request(work.clone(), cx)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn switching_files_preserves_focus_for_find_and_go_to_line(cx: &mut gpui::TestAppContext) {
        let mk = |path: &str, text: &str| FsTextFile {
            path: path.into(), text: text.into(), language: "rust".into(), mime_type: "text/plain".into(),
            byte_size: text.len() as u64, truncated: false, binary: false,
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (ws, window_cx) = cx.add_window_view(|window, cx| {
            let mut w = Workspace::new(tx, Some(window), cx);
            w.project = Some(ProjectScope { id: "p".into(), name: "proj".into(), folders: vec!["/proj".into()] });
            w.target = Some(Target { gateway: "gw".into(), session: "s".into(), profile: "p".into(), root: Some("/proj".into()) });
            w.show_file(mk("/proj/a.rs", "fn a() {}"), cx);
            w
        });
        window_cx.run_until_parked();
        ws.update(window_cx, |w, cx| { w.file = None; cx.notify(); });
        window_cx.run_until_parked();
        assert_eq!(window_cx.update(|w, cx| w.focused(cx)), Some(ws.read_with(window_cx, |w, _| w.focus_handle.clone())));
        ws.update(window_cx, |w, cx| { w.show_file(mk("/proj/b.rs", "fn b() {}"), cx); cx.notify(); });
        window_cx.run_until_parked();
        for act in [Box::new(crate::code_view::OpenFind) as Box<dyn gpui::Action>, Box::new(crate::code_view::OpenGoToLine)] {
            window_cx.update(|w, cx| w.dispatch_action(act, cx));
            window_cx.run_until_parked();
            assert!(ws.read_with(window_cx, |w, cx| w.active_code_view(cx).unwrap().read(cx).bar_is_open()));
            window_cx.dispatch_action(crate::window::ClosePalette);
            window_cx.run_until_parked();
        }
    }
}
