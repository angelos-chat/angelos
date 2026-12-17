//! The Projects tab: each profile's projects with their chats, the project form (new, rename,
//! add a folder), each project's actions and folders, archived projects, and the open chat's
//! Move bar. Grouping comes from the core (`group_project_sessions`), as in the Swift app: an
//! open project lists its own chats (`projects.project_sessions`), with the sidebar rows' live
//! state, not only the chats the sidebar's rows hold.

use std::collections::HashMap;

use gpui::{AnyElement, Context, Focusable, FontWeight, SharedString, Window, div, prelude::*, px};
use hermes_core::{
    cron_jobs::listed_sessions,
    group_project_sessions,
    models::{ProjectInfo, ProjectNode, ProjectSessionsPage},
};

use super::{
    Confirm, Desktop, item,
    sidebar::{heading, muted},
};
use crate::gateway::{ProjectEdit, Request, SessionEdit};
use crate::theme;

#[derive(Clone, Debug)]
pub enum ProjectForm {
    Create {
        profile: String,
    },
    Rename {
        profile: String,
        id: String,
        name: String,
    },
    AddFolder {
        profile: String,
        id: String,
        name: String,
    },
}

impl ProjectForm {
    fn profile(&self) -> &str {
        match self {
            Self::Create { profile }
            | Self::Rename { profile, .. }
            | Self::AddFolder { profile, .. } => profile,
        }
    }
}

/// Stored projects can be edited; git-derived ones and "No Project" cannot.
fn stored(node: &ProjectNode) -> bool {
    !node.is_auto && !node.is_no_project
}

fn small(id: impl Into<gpui::ElementId>, label: &str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    item(id, label.into(), false, enabled).text_xs()
}

impl Desktop {
    pub(super) fn edit_project(
        &mut self,
        profile: String,
        edit: ProjectEdit,
        cx: &mut Context<Self>,
    ) {
        if self.can_edit()
            && !self.project_busy
            && self.send(Request::EditProject { profile, edit }, cx)
        {
            self.project_busy = true;
            cx.notify();
        }
    }

    fn can_edit_projects(&self) -> bool {
        self.can_edit() && !self.project_busy
    }

    fn open_project_form(
        &mut self,
        form: ProjectForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, folder_first) = match &form {
            ProjectForm::Create { .. } => (String::new(), false),
            ProjectForm::Rename { name, .. } => (name.clone(), false),
            ProjectForm::AddFolder { .. } => (String::new(), true),
        };
        self.project_name
            .update(cx, |input, cx| input.restore_draft(name, cx));
        self.project_folder
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        self.project_active = true;
        self.project_form = Some(form);
        let focus = if folder_first {
            self.project_folder.read(cx).focus_handle(cx)
        } else {
            self.project_name.read(cx).focus_handle(cx)
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn submit_project_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.project_form.clone() else {
            return;
        };
        let name = self.project_name.read(cx).content.trim().to_owned();
        let folder = self.project_folder.read(cx).content.trim().to_owned();
        let (profile, edit) = match form {
            ProjectForm::Create { profile } if !name.is_empty() => (
                profile,
                ProjectEdit::Create {
                    name,
                    folder: (!folder.is_empty()).then_some(folder),
                    make_active: self.project_active,
                },
            ),
            ProjectForm::Rename { profile, id, .. } if !name.is_empty() => {
                (profile, ProjectEdit::Rename { id, name })
            }
            ProjectForm::AddFolder { profile, id, .. } if !folder.is_empty() => {
                (profile, ProjectEdit::AddFolder { id, path: folder })
            }
            ProjectForm::AddFolder { .. } => {
                self.notice = "Enter a folder on the gateway host.".into();
                cx.notify();
                return;
            }
            _ => {
                self.notice = "Enter a project name.".into();
                cx.notify();
                return;
            }
        };
        self.edit_project(profile, edit, cx);
    }

    fn project_form_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.project_form.as_ref()?;
        let (title, save, shows_name, shows_folder) = match form {
            ProjectForm::Create { .. } => ("New project".to_owned(), "Create", true, true),
            ProjectForm::Rename { name, .. } => (format!("Rename “{name}”"), "Rename", true, false),
            ProjectForm::AddFolder { name, .. } => (
                format!("Add a folder to “{name}”"),
                "Add folder",
                false,
                true,
            ),
        };
        let creating = matches!(form, ProjectForm::Create { .. });
        let can_save = self.can_edit_projects();
        let field = |input: gpui::Entity<crate::composer::Composer>| {
            div()
                .px_2()
                .rounded_md()
                .border_1()
                .border_color(crate::theme::border())
                .bg(crate::theme::surface())
                .child(input)
        };
        Some(
            div()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(crate::theme::border())
                .bg(crate::theme::surface())
                .flex()
                .flex_col()
                .gap_2()
                .child(heading(title))
                .when(shows_name, |form| {
                    form.child(field(self.project_name.clone()))
                })
                .when(shows_folder, |form| {
                    form.child(field(self.project_folder.clone()))
                        .when(creating, |form| {
                            form.child(muted("The folder is optional."))
                        })
                })
                .when(creating, |form| {
                    form.child(
                        small(
                            "project-make-active",
                            if self.project_active {
                                "☑ Make it the active project"
                            } else {
                                "☐ Make it the active project"
                            },
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.project_active = !this.project_active;
                            cx.notify();
                        })),
                    )
                })
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            small("project-cancel", "Cancel", true).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.project_form = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            item("project-save", save.into(), true, can_save)
                                .text_xs()
                                .when(can_save, |button| {
                                    button.on_click(
                                        cx.listener(|this, _, _, cx| this.submit_project_form(cx)),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn projects_tab(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let can_edit = self.can_edit_projects();
        for (profile_index, group) in self.profiles.iter().enumerate() {
            let profile = group.profile.name.clone();
            if profile_index > 0 {
                out.push(div().h(px(8.)).into_any_element());
            }
            out.push(self.profile_heading(group, cx));
            out.push({
                let profile = profile.clone();
                div()
                    .id(SharedString::from(format!("new-project/{profile}")))
                    .role(gpui::Role::Button)
                    .aria_label("New project")
                    .mt_1()
                    .mb_2()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if can_edit {
                        theme::text()
                    } else {
                        theme::faint()
                    })
                    .when(can_edit, |button| {
                        button
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.border_2().border_color(theme::accent()))
                            .cursor_pointer()
                            .hover(|button| button.bg(theme::hover()))
                            .active(|button| button.bg(theme::selected()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_project_form(
                                    ProjectForm::Create {
                                        profile: profile.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            }))
                    })
                    .child(theme::icon(
                        "folder-plus",
                        13.,
                        if can_edit {
                            theme::accent()
                        } else {
                            theme::faint()
                        },
                    ))
                    .child("New project…")
                    .into_any_element()
            });
            if self
                .project_form
                .as_ref()
                .is_some_and(|form| form.profile() == profile)
            {
                out.extend(self.project_form_view(cx).map(|form| {
                    div().mb_2().child(form).into_any_element()
                }));
            }
            let sessions = listed_sessions(group.clone());
            let projects = match self.projects.get(&profile) {
                None => {
                    out.push(muted("Loading projects…").py_1().into_any_element());
                    continue;
                }
                Some(Err(error)) => {
                    out.push(muted(error.clone()).py_1().into_any_element());
                    out.extend(sessions.iter().map(|row| self.session_row(row, cx)));
                    continue;
                }
                Some(Ok(projects)) => projects,
            };
            let pages: HashMap<String, ProjectSessionsPage> = self
                .project_lists
                .iter()
                .filter(|((owner, _), _)| *owner == profile)
                .filter_map(|((_, id), list)| Some((id.clone(), list.page.clone()?)))
                .collect();
            let grouped = group_project_sessions(sessions, projects.tree.clone(), pages, false);
            let group_count = grouped.len();
            for (index, project) in grouped.into_iter().enumerate() {
                let key = format!("{profile}/{}", project.id);
                let open = !self.collapsed.contains(&key);
                let active = project
                    .project
                    .as_ref()
                    .is_some_and(|node| projects.tree.active_id.as_ref() == Some(&node.id));
                // The tree's count: the list may show only the newest page.
                let count = project
                    .project
                    .as_ref()
                    .filter(|node| !node.is_no_project)
                    .map_or(project.sessions.len(), |node| node.session_count as usize);
                let fold_key = key.clone();
                let read_on_open = project
                    .project
                    .as_ref()
                    .filter(|node| !node.is_no_project)
                    .map(|node| (profile.clone(), node.id.clone()));
                let opened = read_on_open.clone();
                let header = div()
                    .id(SharedString::from(format!("fold/{key}")))
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .cursor_pointer()
                    .hover(|row| row.bg(theme::hover()))
                    .active(|row| row.bg(theme::selected()))
                    .child(theme::icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.,
                        theme::faint(),
                    ))
                    .child(theme::icon(
                        if project.project.as_ref().is_some_and(|n| n.is_no_project) {
                            "message-square"
                        } else {
                            "folder"
                        },
                        14.,
                        if active {
                            theme::accent()
                        } else {
                            theme::muted()
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(project.title.clone()),
                    )
                    .when(active, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(theme::accent_soft())
                                .text_size(px(10.5))
                                .line_height(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::accent())
                                .child("Active"),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded_full()
                            .bg(theme::hover())
                            .text_size(px(10.5))
                            .line_height(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::faint())
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&fold_key) {
                            this.collapsed.insert(fold_key.clone());
                        } else if opened.is_some() {
                            // Opened: it reads its chats unless held and nothing moved since.
                            this.show_projects(cx);
                        }
                        cx.notify();
                    }));

                let quick_new = project
                    .project
                    .as_ref()
                    .and_then(|node| node.path.clone())
                    .filter(|path| !path.is_empty())
                    .map(|path| {
                        let profile = profile.clone();
                        let project_id = project
                            .project
                            .as_ref()
                            .filter(|n| !n.is_no_project)
                            .map(|n| n.id.clone());
                        let project_label = project
                            .project
                            .as_ref()
                            .filter(|n| !n.is_no_project)
                            .map(|n| n.label.clone());
                        let can_draft = self.can_switch();
                        theme::icon_button(
                            SharedString::from(format!("project-quick-new/{key}")),
                            "plus",
                            "New chat in project",
                            false,
                            can_draft,
                        )
                        .when(can_draft, |button| {
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.open_draft(
                                    Some(profile.clone()),
                                    project_id.clone(),
                                    project_label.clone(),
                                    Some(path.clone()),
                                    cx,
                                );
                            }))
                        })
                    });

                let menu_open = self.project_menu.as_ref() == Some(&key);
                let menu = project.project.as_ref().map(|node| {
                    let menu_key = key.clone();
                    let info = projects.stored.iter().find(|info| info.id == node.id);
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .child(
                            theme::icon_button(
                                SharedString::from(format!("project-menu/{key}")),
                                "ellipsis",
                                "Project options",
                                menu_open,
                                true,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.project_menu = if this.project_menu.as_ref() == Some(&menu_key)
                                {
                                    None
                                } else {
                                    Some(menu_key.clone())
                                };
                                cx.notify();
                            })),
                        )
                        .children(
                            menu_open
                                .then(|| self.project_popover(&profile, node, info, active, cx)),
                        )
                });

                let mut project_group = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(index > 0, |card| card.mt_2())
                    .when(index + 1 < group_count, |card| {
                        card.pb_2().border_b_1().border_color(theme::border())
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(header)
                            .children(quick_new)
                            .children(menu),
                    );

                if open {
                    let mut list = div()
                        .ml(px(14.))
                        .pl(px(10.))
                        .border_l_1()
                        .border_color(theme::border())
                        .flex()
                        .flex_col()
                        .gap(px(2.));
                    if project.sessions.is_empty() {
                        list = list.child(muted("No chats yet.").px_2().py_1());
                    } else {
                        list = list.children(
                            project
                                .sessions
                                .iter()
                                .map(|row| self.session_row(row, cx)),
                        );
                    }
                    if project.has_more
                        && let Some(project_key) = read_on_open.clone()
                    {
                        list = list.child(
                            small(
                                SharedString::from(format!("project-older/{key}")),
                                "Load older chats",
                                self.connected,
                            )
                            .when(self.connected, |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_older_project_sessions(project_key.clone(), cx);
                                }))
                            }),
                        );
                    }
                    project_group = project_group.child(list);
                }
                out.push(project_group.into_any_element());
            }
            let archived: Vec<&ProjectInfo> = projects
                .stored
                .iter()
                .filter(|info| info.archived)
                .collect();
            if !archived.is_empty() {
                let archive_key = self.fold_key(format!("archived-projects/{profile}"));
                let archive_open = !self.collapsed.contains(&archive_key);
                let mut section = div()
                    .mt_3()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(self.fold_header(
                        archive_key,
                        Some(theme::icon("archive", 12., theme::muted()).into_any_element()),
                        "Archived projects".into(),
                        archived.len(),
                        0.,
                        cx,
                    ));
                if archive_open {
                    for info in archived {
                        let (profile, id) = (profile.clone(), info.id.clone());
                        section = section.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .pl_3()
                                .pr_1()
                                .py_1()
                                .rounded(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .text_color(theme::muted())
                                        .child(info.name.clone()),
                                )
                                .child(
                                    small(
                                        SharedString::from(format!(
                                            "restore-project/{profile}/{id}"
                                        )),
                                        "Restore",
                                        can_edit,
                                    )
                                    .when(can_edit, |button| {
                                        button.on_click(cx.listener(move |this, _, _, cx| {
                                            this.edit_project(
                                                profile.clone(),
                                                ProjectEdit::Archive {
                                                    id: id.clone(),
                                                    archived: false,
                                                },
                                                cx,
                                            );
                                        }))
                                    }),
                                ),
                        );
                    }
                }
                out.push(section.into_any_element());
            }
        }
        out
    }

    /// Floating popover menu for a project's actions and folders.
    fn project_popover(
        &self,
        profile: &str,
        node: &ProjectNode,
        info: Option<&ProjectInfo>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_edit = self.can_edit_projects();
        let key = format!("{profile}/{}", node.id);
        let mut rows: Vec<AnyElement> = Vec::new();
        if let Some(path) = node.path.clone().filter(|path| !path.is_empty()) {
            let profile = profile.to_owned();
            let project_id = (!node.is_no_project).then(|| node.id.clone());
            let project_label = (!node.is_no_project).then(|| node.label.clone());
            let can_draft = self.can_switch();
            rows.push(
                theme::menu_row(
                    SharedString::from(format!("project-new-chat/{key}")),
                    Some("plus"),
                    "New chat",
                    can_draft,
                )
                .when(can_draft, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.project_menu = None;
                        this.open_draft(
                            Some(profile.clone()),
                            project_id.clone(),
                            project_label.clone(),
                            Some(path.clone()),
                            cx,
                        );
                    }))
                })
                .into_any_element(),
            );
        }
        if !node.is_no_project && (active || !node.is_auto) {
            let (profile, id) = (profile.to_owned(), node.id.clone());
            rows.push(
                theme::menu_row(
                    SharedString::from(format!("project-active/{key}")),
                    Some(if active { "circle-x" } else { "circle-check" }),
                    if active { "Clear active" } else { "Set active" },
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(move |this, _, _, cx| {
                        this.project_menu = None;
                        let target = (!active).then(|| id.clone());
                        this.edit_project(profile.clone(), ProjectEdit::SetActive(target), cx);
                    }))
                })
                .into_any_element(),
            );
        }
        let mut folders = Vec::new();
        if stored(node) {
            let form = |form: ProjectForm| {
                move |this: &mut Desktop,
                      _: &gpui::ClickEvent,
                      window: &mut Window,
                      cx: &mut Context<Desktop>| {
                    this.project_menu = None;
                    this.open_project_form(form.clone(), window, cx)
                }
            };
            let (profile_s, id, name) = (profile.to_owned(), node.id.clone(), node.label.clone());
            rows.push(
                theme::menu_row(
                    SharedString::from(format!("project-rename/{key}")),
                    Some("pencil"),
                    "Rename…",
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(form(ProjectForm::Rename {
                        profile: profile_s.clone(),
                        id: id.clone(),
                        name: name.clone(),
                    })))
                })
                .into_any_element(),
            );
            rows.push(
                theme::menu_row(
                    SharedString::from(format!("project-add-folder/{key}")),
                    Some("folder-plus"),
                    "Add folder…",
                    can_edit,
                )
                .when(can_edit, |button| {
                    button.on_click(cx.listener(form(ProjectForm::AddFolder {
                        profile: profile_s.clone(),
                        id: id.clone(),
                        name: name.clone(),
                    })))
                })
                .into_any_element(),
            );
            {
                let (profile, id) = (profile_s.clone(), id.clone());
                rows.push(
                    theme::menu_row(
                        SharedString::from(format!("project-archive/{key}")),
                        Some("archive"),
                        "Archive",
                        can_edit,
                    )
                    .when(can_edit, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.project_menu = None;
                            this.edit_project(
                                profile.clone(),
                                ProjectEdit::Archive {
                                    id: id.clone(),
                                    archived: true,
                                },
                                cx,
                            );
                        }))
                    })
                    .into_any_element(),
                );
            }
            {
                let (profile, id, name) = (profile_s.clone(), id.clone(), name.clone());
                rows.push(div().my_1().h(px(1.)).bg(theme::border()).into_any_element());
                rows.push(
                    theme::menu_row(
                        SharedString::from(format!("project-delete/{key}")),
                        Some("trash-2"),
                        "Delete…",
                        can_edit,
                    )
                    .text_color(theme::danger())
                    .when(can_edit, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.project_menu = None;
                            this.confirm_delete = Some(Confirm::Project {
                                profile: profile.clone(),
                                id: id.clone(),
                                name: name.clone(),
                            });
                            cx.notify();
                        }))
                    })
                    .into_any_element(),
                );
            }
            if let Some(info) = info {
                for (index, path) in info.folders.iter().enumerate() {
                    let primary = info.primary_path.as_ref() == Some(path);
                    let make_primary = (!primary).then(|| {
                        let (profile, id, path) = (profile_s.clone(), id.clone(), path.clone());
                        small(("project-primary", index), "Make main", can_edit).when(
                            can_edit,
                            |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.project_menu = None;
                                    this.edit_project(
                                        profile.clone(),
                                        ProjectEdit::MakePrimary {
                                            id: id.clone(),
                                            path: path.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            },
                        )
                    });
                    let remove = {
                        let (profile, id, path) = (profile_s.clone(), id.clone(), path.clone());
                        small(("project-remove-folder", index), "Remove", can_edit).when(
                            can_edit,
                            |button| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.project_menu = None;
                                    this.edit_project(
                                        profile.clone(),
                                        ProjectEdit::RemoveFolder {
                                            id: id.clone(),
                                            path: path.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            },
                        )
                    };
                    folders.push(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .bg(theme::surface_alt())
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme::muted())
                                    .child(if primary {
                                        format!("{path} (main)")
                                    } else {
                                        path.clone()
                                    }),
                            )
                            .child(div().flex().gap_1().children(make_primary).child(remove))
                            .into_any_element(),
                    );
                }
            }
        }
        let menu = div()
            .w(px(248.))
            .flex()
            .flex_col()
            .children(rows)
            .when(!folders.is_empty(), |menu| {
                menu.child(div().my_1().h(px(1.)).bg(theme::border()))
                    .child(
                        div()
                            .px_2()
                            .pb_1()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::muted())
                            .child("Folders"),
                    )
                    .child(div().flex().flex_col().gap_1().children(folders))
            });
        theme::popover(
            self.viewport,
            gpui::Anchor::TopLeft,
            gpui::point(px(0.), px(4.)),
            menu,
            cx.listener(|this, _, _, cx| {
                this.project_menu = None;
                cx.notify();
            }),
        )
        .into_any_element()
    }

    pub(super) fn begin_move(
        &mut self,
        id: String,
        stored_id: Option<String>,
        profile: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        self.move_search
            .update(cx, |input, cx| input.restore_draft(String::new(), cx));
        if !matches!(self.projects.get(&profile), Some(Ok(_))) {
            self.send(Request::Projects(vec![profile.clone()]), cx);
        }
        let stored_id = stored_id.or_else(|| {
            let gw = self.gateway.as_ref()?;
            self.chat_for(&(gw.clone(), id.clone()))
                .filter(|chat| chat.profile == profile)
                .and_then(|chat| chat.stored_id.clone())
        });
        self.moving = Some(crate::chat_view::MoveTarget {
            id,
            stored_id,
            profile,
            title,
        });
        cx.notify();
    }

    pub(super) fn move_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let target = self.moving.as_ref()?;
        let mut list = div().id("move-choices").max_h(px(320.)).overflow_y_scroll();
        match self.projects.get(&target.profile) {
            None => list = list.child(muted("Loading projects…")),
            Some(Err(message)) => list = list.child(muted(message.clone())),
            Some(Ok(projects)) => {
                let query = self.move_search.read(cx).content.clone();
                for (n, choice) in target
                    .choices(&projects.tree, &query)
                    .into_iter()
                    .enumerate()
                {
                    let (id, profile) = (target.id.clone(), target.profile.clone());
                    let project = choice.project;
                    let Some(path) = project.path else { continue };
                    let icon = if project.is_no_project { "x" } else { "folder" };
                    list = list.child(div().id(("move-target", n)).flex().items_center().p_2().gap_2()
                        .rounded_md().cursor_pointer()
                        .when(choice.current, |d| d.bg(theme::selected()))
                        .hover(|d| d.bg(theme::hover()))
                        .child(theme::icon(icon, 16., theme::muted()))
                        .child(div().flex_1().min_w_0().child(div().truncate().child(project.label))
                            .when(!project.is_no_project, |d| d.child(muted(path.clone()).font_family(theme::FONT_MONO).truncate())))
                        .when(choice.current, |d| d.child(theme::icon("check", 16., theme::text())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.moving = None;
                            if !choice.current {
                                this.edit_session(id.clone(), profile.clone(), SessionEdit::Move(path.clone()), cx);
                            }
                            cx.notify();
                        })));
                }
            }
        }
        let card = div()
            .w(px(420.))
            .bg(theme::sidebar())
            .p_4()
            .rounded(px(16.))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Move to project"),
            )
            .child(muted(target.title.clone()).truncate())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .bg(theme::surface())
                    .rounded_md()
                    .p_2()
                    .child(theme::icon("search", 14., theme::muted()))
                    .child(div().flex_1().min_w_0().child(self.move_search.clone())),
            )
            .child(list)
            .child(div().flex().justify_end().child(
                item("cancel-move", "Cancel".into(), false, true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.moving = None;
                        cx.notify();
                    },
                )),
            ));
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::scrim())
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.moving = None;
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext, TestAppContext};

    use super::*;
    use crate::window::chats::Chat;

    #[gpui::test]
    fn begin_move_resolves_stored_id_for_parked_chat(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let view = cx.new(|cx| {
            let mut d = Desktop::new(dir.path().to_path_buf(), None, cx);
            d.requests = tx;
            d.gateway = Some("gw".into());
            d.session = Some(("s1".into(), "default".into()));
            d.chat = Chat {
                gateway: "gw".into(),
                id: "s1".into(),
                profile: "default".into(),
                stored_id: Some("stored-1".into()),
                ..Chat::default()
            };
            d.live.insert(
                ("gw".into(), "s2".into()),
                Chat {
                    gateway: "gw".into(),
                    id: "s2".into(),
                    profile: "default".into(),
                    stored_id: Some("stored-2".into()),
                    ..Chat::default()
                },
            );
            d
        });

        view.update(cx, |d, cx| {
            d.begin_move("s2".into(), None, "default".into(), "Parked".into(), cx);
        });
        view.read_with(cx, |d, _| {
            let target = d.moving.as_ref().expect("move target created");
            assert_eq!(target.id, "s2");
            assert_eq!(target.stored_id.as_deref(), Some("stored-2"));
        });
    }
}
