use super::*;
use hermes_core::{composer::model_provider_hidden, settings::safe_external_browser_url};

impl Settings {
    pub(super) fn model_preferences(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = self.hide_nous_models;
        let enabled = self.interactive();
        div()
            .id("hide-nous-models")
            .role(gpui::Role::Switch)
            .aria_label("Hide Nous Research Models")
            .aria_toggled(if hidden {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .when(enabled, |row| {
                row.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|row| row.bg(theme::hover()))
            })
            .when(!enabled, |row| row.aria_description("Disabled"))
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
                    .gap_1()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Hide Nous Research Models"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::muted())
                            .child("Hide this provider in model pickers on this device."),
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
                    .child(if hidden { "On" } else { "Off" })
                    .child(
                        div()
                            .w(px(32.))
                            .h(px(18.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(if hidden {
                                theme::accent()
                            } else {
                                theme::muted()
                            })
                            .flex()
                            .items_center()
                            .when(hidden, |track| track.justify_end())
                            .child(div().size(px(14.)).rounded_full().bg(theme::surface())),
                    ),
            )
            .when(enabled, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    if !this.interactive() {
                        return;
                    }
                    this.hide_nous_models = !this.hide_nous_models;
                    cx.emit(Event::HideNousModels(this.hide_nous_models));
                    cx.notify();
                }))
            })
    }

    /// General: the choices kept on this Mac (the settings sketch's `generalPage`). Today that is
    /// "Hide Nous Research Models", which sat at the top of Models.
    pub(super) fn general_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .px(px(6.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child("Models"),
            )
            .child(self.model_preferences(cx))
            .child(
                div()
                    .px(px(6.))
                    .text_xs()
                    .text_color(theme::muted())
                    .child("Device-only. Gateway model settings are under Agent → Models."),
            )
            .into_any_element()
    }

    /// The sites whose links open without asking, each with a button to stop trusting it.
    pub(super) fn trusted_sites_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let sites = crate::links::trusted(cx);
        if sites.is_empty() {
            return div()
                .text_sm()
                .text_color(theme::muted())
                .child("No trusted sites. Links ask before they open.")
                .into_any_element();
        }
        let enabled = self.interactive();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(sites.into_iter().enumerate().map(|(index, site)| {
                let label = format!("Remove {site}");
                div()
                    .id(("trusted-site", index))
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
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(site.clone()),
                    )
                    .child(
                        button(("remove-trusted-site", index), "Remove", false, enabled)
                            .flex_none()
                            .aria_label(label)
                            .when(enabled, |b| {
                                b.on_click(cx.listener(move |_, _, _, cx| {
                                    crate::links::forget(&site, cx);
                                    cx.notify();
                                }))
                            }),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn remote_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(editor) = &self.editor {
            return self.render_editor(editor, cx);
        }
        if self.page == Page::Config {
            return self.config_panel(cx);
        }
        let enabled = self.interactive();
        let query = self.filter.read(cx).content.trim().to_lowercase();
        match self.data.as_ref() {
            Some(Data::Profiles(profiles)) => {
                let entries = profiles
                    .iter()
                    .map(|profile| {
                        let id = profile.name.clone();
                        let display = if profile.display_name.is_empty() {
                            id.clone()
                        } else {
                            profile.display_name.clone()
                        };
                        let description = profile.description.clone();
                        let edit_name = if profile.is_default {
                            profile.display_name.clone()
                        } else {
                            id.clone()
                        };
                        let rename = id.clone();
                        let describe = id.clone();
                        let name_label = if profile.is_default {
                            "Display name"
                        } else {
                            "Profile name"
                        };
                        let soul = id.clone();
                        row(
                            display,
                            if description.is_empty() {
                                format!("{} · {} skills", id, profile.skill_count)
                            } else {
                                description.clone()
                            },
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(button("rename-profile", "Rename…", false, enabled).when(
                                    enabled,
                                    |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.show_editor(
                                                EditorKind::Rename { id: rename.clone() },
                                                name_label,
                                                &edit_name,
                                                cx,
                                            )
                                        }))
                                    },
                                ))
                                .child(
                                    button("describe-profile", "Edit description…", false, enabled)
                                        .when(enabled, |b| {
                                            b.on_click(cx.listener(move |this, _, _, cx| {
                                                this.show_editor(
                                                    EditorKind::Describe {
                                                        id: describe.clone(),
                                                    },
                                                    "Description",
                                                    &description,
                                                    cx,
                                                )
                                            }))
                                        }),
                                )
                                .child(work_button(
                                    "edit-soul",
                                    "Open SOUL.md",
                                    false,
                                    enabled,
                                    move || Work::LoadSoul(soul.clone()),
                                    cx,
                                )),
                        )
                        .id(SharedString::from(id))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(entries)
                    .child(div().flex().child(
                        button("add-profile", "New profile…", true, enabled).when(enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                let mut form =
                                    Editor::new(EditorKind::CreateProfile, "Profile name", "", cx);
                                form.inputs.push(field("Clone from (optional)", "", cx));
                                this.editor = Some(form);
                                cx.notify();
                            }))
                        }),
                    ))
                    .into_any_element()
            }
            Some(Data::Models(options)) => {
                let current = options.model.as_deref().unwrap_or("Gateway default");
                let provider = options.provider.as_deref();
                let hidden_current = options.model.is_some()
                    && (provider
                        .is_some_and(|slug| model_provider_hidden(slug, self.hide_nous_models))
                        || options.providers.iter().any(|entry| {
                            model_provider_hidden(&entry.slug, self.hide_nous_models)
                                && provider.map_or(entry.is_current, |name| name == entry.name)
                        }));
                let model_list = options
                    .providers
                    .iter()
                    .filter(|provider| {
                        !model_provider_hidden(&provider.slug, self.hide_nous_models)
                    })
                    .filter(|provider| {
                        provider.name.to_lowercase().contains(&query)
                            || provider
                                .models
                                .iter()
                                .any(|model| model.to_lowercase().contains(&query))
                    })
                    .map(|provider| {
                        let slug = provider.slug.clone();
                        let current_provider = options.provider.as_deref() == Some(&slug);
                        let provider_matches = provider.name.to_lowercase().contains(&query);
                        let entries = provider
                            .models
                            .iter()
                            .filter(|model| {
                                provider_matches || model.to_lowercase().contains(&query)
                            })
                            .take(80)
                            .enumerate()
                            .map(|(index, model)| {
                                let active = current_provider && current == model;
                                let can_pick =
                                    enabled && !active && provider.authenticated != Some(false);
                                let model = model.clone();
                                let value = model.clone();
                                let provider = slug.clone();
                                work_button(
                                    ("select-model", index),
                                    model,
                                    active,
                                    can_pick,
                                    move || Work::SetModel {
                                        model: value.clone(),
                                        provider: provider.clone(),
                                        confirmed: false,
                                    },
                                    cx,
                                )
                            })
                            .collect::<Vec<_>>();
                        row(
                            provider.name.clone(),
                            provider.warning.clone().unwrap_or_else(|| {
                                if provider.authenticated == Some(false) {
                                    "Credentials required".into()
                                } else {
                                    slug.clone()
                                }
                            }),
                        )
                        .child(div().flex().flex_wrap().gap_2().children(entries))
                        .id(SharedString::from(slug))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        row("Default model", current.to_owned()).when(hidden_current, |row| {
                            row.child(
                                div()
                                    .text_sm()
                                    .text_color(theme::muted())
                                    .child("This Nous Research model is hidden from the picker."),
                            )
                        }),
                    )
                    .child(self.filter.clone())
                    .children(model_list)
                    .into_any_element()
            }
            Some(Data::Keys(keys)) => {
                let entries = keys.iter().filter(|key| !key.channel_managed && (key.key.to_lowercase().contains(&query) || key.description.to_lowercase().contains(&query))).map(|entry| {
                    let key = entry.key.clone();
                    let remove = key.clone();
                    let name = key.clone();
                    let subtitle = format!("{} {}", if entry.is_set { "Set." } else { "Unset." }, entry.description);
                    row(entry.key.clone(), subtitle)
                        .child(div().flex().gap_2()
                            .child(button("set-key", "Set value…", false, enabled).when(enabled, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| this.set_key(key.clone(), cx)))
                            }))
                            .when(entry.is_set, |actions| actions.child(
                                button("delete-key", "Remove value…", false, enabled).when(enabled, |b| {
                                    b.on_click(cx.listener(move |this, _, window, cx| {
                                        let key = remove.clone();
                                        this.confirm(
                                            window,
                                            &format!("Remove {name}?"),
                                            "This removes the credential from the selected profile.",
                                            "Remove",
                                            ConfirmAction::DeleteKey(key),
                                            cx,
                                        );
                                    }))
                                })
                            )))
                        .id(SharedString::from(entry.key.clone()))
                }).collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().flex().child(
                        button("add-key", "Add environment variable…", true, enabled).when(
                            enabled,
                            |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.show_editor(EditorKind::AddKey, "Variable name", "", cx)
                                }))
                            },
                        ),
                    ))
                    .child(self.filter.clone())
                    .children(entries)
                    .into_any_element()
            }
            Some(Data::Memory(memory, curator)) => {
                let current = memory.active.trim();
                let providers = memory
                    .providers
                    .iter()
                    .map(|provider| {
                        let name = provider.name.clone();
                        row(
                            name.clone(),
                            format!("{} · {}", provider.status, provider.description),
                        )
                        .child(div().flex().child(work_button(
                            "set-memory",
                            if current == provider.name {
                                "Current"
                            } else {
                                "Use provider"
                            },
                            current == provider.name,
                            enabled
                                && current != provider.name
                                && provider.available
                                && provider.configured,
                            move || Work::SetMemory(name.clone()),
                            cx,
                        )))
                        .id(SharedString::from(provider.name.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        row(
                            "Built-in memory",
                            format!(
                                "MEMORY.md · {} bytes   USER.md · {} bytes",
                                memory.memory_bytes, memory.user_bytes
                            ),
                        )
                        .child(div().flex().child(work_button(
                            "use-built-in",
                            if current.is_empty() {
                                "Current"
                            } else {
                                "Use built-in memory"
                            },
                            current.is_empty(),
                            enabled && !current.is_empty(),
                            || Work::SetMemory(String::new()),
                            cx,
                        ))),
                    )
                    .children(providers)
                    .children(curator.as_ref().map(|curator| {
                        let paused = curator.paused;
                        row(
                            "Skill curator",
                            if curator.enabled {
                                if paused { "Paused" } else { "Running" }
                            } else {
                                "Disabled"
                            },
                        )
                        .child(div().flex().child(work_button(
                            "curator-toggle",
                            if paused { "Resume" } else { "Pause" },
                            false,
                            enabled && curator.enabled,
                            move || Work::CuratorPause(!paused),
                            cx,
                        )))
                    }))
                    .into_any_element()
            }
            Some(Data::Delegation(routes, live)) => {
                let entries = routes
                    .backends
                    .iter()
                    .map(|backend| {
                        let current = backend.name == routes.configured;
                        let id = backend.name.clone();
                        row(
                            backend.label.clone(),
                            backend
                                .reason
                                .clone()
                                .unwrap_or_else(|| backend.description.clone()),
                        )
                        .child(div().flex().child(work_button(
                            "choose-delegation",
                            if current { "Current" } else { "Use backend" },
                            current,
                            enabled && backend.available && !current,
                            move || Work::DelegateBackend(id.clone()),
                            cx,
                        )))
                        .id(SharedString::from(backend.name.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(
                        routes
                            .blocked_reason
                            .clone()
                            .map(|note| row("Routing", note)),
                    )
                    .children(live.as_ref().map(|status| {
                        let paused = status.paused;
                        row(
                            if paused {
                                "Delegation paused"
                            } else {
                                "Delegation active"
                            },
                            format!("{} active subagents", status.active.len()),
                        )
                        .child(div().flex().child(work_button(
                            "pause-delegation",
                            if paused { "Resume" } else { "Pause" },
                            false,
                            enabled,
                            move || Work::DelegatePause(!paused),
                            cx,
                        )))
                    }))
                    .children(entries)
                    .children(routes.model_options.iter().map(|route| {
                        row(
                            route.name.clone(),
                            format!("{} · {}", route.provider, route.model),
                        )
                    }))
                    .children(
                        routes
                            .profile_routes
                            .iter()
                            .map(|route| row(route.name.clone(), route.description.clone())),
                    )
                    .into_any_element()
            }
            Some(Data::Cron(jobs)) => {
                let list = jobs
                    .iter()
                    .map(|job| {
                        let id = job.id.clone();
                        let pause = job.enabled;
                        let detail = format!("{} · {}", job.schedule_display, job.state);
                        row(job.title.clone(), detail)
                            .children(job.next_run_at.as_ref().map(|next| {
                                div()
                                    .text_sm()
                                    .text_color(crate::theme::muted())
                                    .child(format!("Next run {next}"))
                            }))
                            .child(div().flex().child(work_button(
                                "cron-pause",
                                if pause { "Pause" } else { "Resume" },
                                false,
                                enabled,
                                move || Work::CronPause {
                                    id: id.clone(),
                                    pause,
                                },
                                cx,
                            )))
                            .id(SharedString::from(job.id.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(jobs.is_empty(), |area| {
                        area.child("This profile has no scheduled jobs.")
                    })
                    .children(list)
                    .into_any_element()
            }
            Some(Data::Messaging(platforms)) => {
                let list = platforms
                    .iter()
                    .map(|platform| {
                        let id = platform.id.clone();
                        let is_on = platform.enabled;
                        let detail = platform
                            .error_message
                            .clone()
                            .unwrap_or_else(|| platform.state.clone());
                        row(platform.name.clone(), detail)
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(work_button(
                                        "messaging-toggle",
                                        if is_on { "Disable" } else { "Enable" },
                                        false,
                                        enabled
                                            && (platform.configured || is_on)
                                            && !platform.relay_fronted,
                                        move || Work::Messaging {
                                            id: id.clone(),
                                            enabled: !is_on,
                                        },
                                        cx,
                                    ))
                                    .children(platform.docs_url.clone().map(|url| {
                                        url_button("platform-docs", "Setup guide", url, cx)
                                    })),
                            )
                            .id(SharedString::from(platform.id.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(list)
                    .into_any_element()
            }
            Some(Data::Webhooks(state)) => {
                let routes = state
                    .subscriptions
                    .iter()
                    .map(|route| {
                        let name = route.name.clone();
                        let active = route.enabled;
                        row(name.clone(), route.events.join(", "))
                            .child(div().flex().child(work_button(
                                "webhook-toggle",
                                if active { "Disable" } else { "Enable" },
                                false,
                                enabled && state.enabled,
                                move || Work::WebhookToggle {
                                    name: name.clone(),
                                    enabled: !active,
                                },
                                cx,
                            )))
                            .id(SharedString::from(route.name.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .when(!state.enabled, |area| {
                        area.child(div().flex().child(work_button(
                            "webhooks-enable",
                            "Enable webhooks",
                            true,
                            enabled,
                            || Work::WebhookEnable,
                            cx,
                        )))
                    })
                    .when(state.enabled && state.subscriptions.is_empty(), |area| {
                        area.child("No webhook routes.")
                    })
                    .children(routes)
                    .into_any_element()
            }
            Some(Data::Vault(items, sources)) => {
                let entries = sources
                    .iter()
                    .flatten()
                    .map(|source| {
                        let name = source.name.clone();
                        let active = source.enabled;
                        let state = if source.needs_unlock && !source.unlocked {
                            "Locked"
                        } else if active {
                            "Enabled"
                        } else {
                            "Disabled"
                        };
                        row(source.display_name.clone(), state)
                            .child(div().flex().child(work_button(
                                "vault-source-toggle",
                                if active { "Disable" } else { "Enable" },
                                false,
                                enabled && source.installed,
                                move || Work::VaultSource {
                                    name: name.clone(),
                                    enabled: !active,
                                },
                                cx,
                            )))
                            .id(SharedString::from(source.name.clone()))
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(entries)
                    .when(items.is_empty(), |area| {
                        area.child("No vault items are visible for this profile.")
                    })
                    .children(items.iter().map(|item| {
                        row(
                            item.label.clone(),
                            format!("{} · {}", item.kind, item.backend),
                        )
                    }))
                    .into_any_element()
            }
            Some(Data::Capabilities {
                skills,
                toolsets,
                terminal,
                mcp,
            }) => self.capabilities(skills, toolsets, terminal, mcp, cx),
            Some(Data::Billing(state)) => {
                let account = state.org_name.as_deref().unwrap_or("Account");
                let balance = state
                    .balance_display
                    .as_deref()
                    .unwrap_or("Balance unavailable");
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(row(
                        account.to_owned(),
                        if state.logged_in {
                            balance.to_owned()
                        } else {
                            "Sign in to see billing.".into()
                        },
                    ))
                    .children(state.error.clone().map(|error| {
                        div()
                            .text_sm()
                            .text_color(crate::theme::muted())
                            .child(error)
                    }))
                    .children(state.portal_url.clone().map(|url| {
                        div().flex().child(url_button(
                            "billing-portal",
                            "Open billing portal",
                            url,
                            cx,
                        ))
                    }))
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn capabilities(
        &self,
        skills: &Result<Vec<hermes_core::capabilities::SkillRow>, String>,
        toolsets: &Result<Vec<hermes_core::capabilities::ToolsetRow>, String>,
        terminal: &Result<hermes_core::capabilities::TerminalBackends, String>,
        mcp: &Result<Vec<hermes_core::capabilities::McpServer>, String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = self.interactive();
        let skill_rows = skills.as_ref().map(|skills| {
            skills
                .iter()
                .map(|skill| {
                    let name = skill.name.clone();
                    let lock_name = name.clone();
                    let source_name = name.clone();
                    let active = skill.enabled;
                    let locked = skill.locked;
                    row(name.clone(), skill.description.clone())
                        .id(SharedString::from(name.clone()))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(work_button(
                                    "skill-toggle",
                                    if active { "Disable" } else { "Enable" },
                                    false,
                                    enabled,
                                    move || Work::Skill {
                                        name: name.clone(),
                                        enabled: !active,
                                    },
                                    cx,
                                ))
                                .child(work_button(
                                    "skill-lock",
                                    if locked { "Unlock" } else { "Lock" },
                                    false,
                                    enabled,
                                    move || Work::SkillLock {
                                        name: lock_name.clone(),
                                        locked: !locked,
                                    },
                                    cx,
                                ))
                                .child(work_button(
                                    "skill-open",
                                    "Open SKILL.md",
                                    false,
                                    enabled,
                                    move || Work::SkillContent(source_name.clone()),
                                    cx,
                                )),
                        )
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        });
        let toolset_rows = toolsets.as_ref().map(|toolsets| {
            toolsets
                .iter()
                .map(|toolset| {
                    let name = toolset.name.clone();
                    let active = toolset.enabled;
                    row(toolset.label.clone(), toolset.description.clone())
                        .id(SharedString::from(name.clone()))
                        .child(div().flex().child(work_button(
                            "toolset-toggle",
                            if active { "Disable" } else { "Enable" },
                            false,
                            enabled && (active || toolset.configured),
                            move || Work::Toolset {
                                name: name.clone(),
                                enabled: !active,
                            },
                            cx,
                        )))
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        });
        let terminal_rows = terminal.as_ref().map(|terminal| {
            terminal
                .backends
                .iter()
                .map(|backend| {
                    let name = backend.name.clone();
                    let active = terminal.active == name;
                    row(
                        backend.label.clone(),
                        backend
                            .detail
                            .clone()
                            .unwrap_or_else(|| backend.description.clone()),
                    )
                    .id(SharedString::from(name.clone()))
                    .child(div().flex().child(work_button(
                        "terminal-backend",
                        if active { "Current" } else { "Use backend" },
                        active,
                        enabled && !active && backend.status == "ready",
                        move || Work::SelectTerminal(name.clone()),
                        cx,
                    )))
                    .into_any_element()
                })
                .collect::<Vec<_>>()
        });
        let mcp_rows = mcp.as_ref().map(|servers| {
            servers
                .iter()
                .map(|server| {
                    let name = server.name.clone();
                    let active = server.enabled;
                    row(name.clone(), server.transport.clone())
                        .id(SharedString::from(name.clone()))
                        .child(div().flex().child(work_button(
                            "mcp-toggle",
                            if active { "Disable" } else { "Enable" },
                            false,
                            enabled && server.plugin.is_none(),
                            move || Work::McpToggle {
                                name: name.clone(),
                                enabled: !active,
                            },
                            cx,
                        )))
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(group("Skills", skill_rows))
            .child(group("Toolsets", toolset_rows))
            .child(group("Terminal backends", terminal_rows))
            .child(group("MCP servers", mcp_rows))
            .into_any_element()
    }

    fn show_editor(
        &mut self,
        kind: EditorKind,
        title: &str,
        content: &str,
        cx: &mut Context<Self>,
    ) {
        self.editor = Some(Editor::new(kind, title, content, cx));
        self.status.clear();
        cx.notify();
    }

    fn set_key(&mut self, key: String, cx: &mut Context<Self>) {
        let key = key.trim().to_owned();
        if key.is_empty() {
            self.status = "Enter an environment variable name.".into();
            self.error = true;
            cx.notify();
            return;
        }
        self.read_secret(
            "Set environment variable",
            format!("Enter the value for {key}."),
            false,
            None,
            move |this, value, cx| {
                this.perform(Work::SetKey { key, value }, cx);
            },
            cx,
        );
    }

    fn render_editor(&self, editor: &Editor, cx: &mut Context<Self>) -> AnyElement {
        let enabled = self.interactive();
        if let EditorKind::ReadOnly(contents) = &editor.kind {
            return div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    button("cancel-editor", "Back", false, enabled).when(enabled, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            this.editor = None;
                            cx.notify();
                        }))
                    }),
                )
                .child(crate::markdown::code_block(
                    "settings-source",
                    editor.title.clone().into(),
                    contents.clone().into(),
                    crate::select::At {
                        scope: "settings".into(),
                        block: (0, 0),
                    },
                ))
                .into_any_element();
        }
        if let EditorKind::ConfirmModel { model, .. } = &editor.kind {
            let notice =
                hermes_core::design::model_switch_notice(editor.title.clone(), model.clone());
            return crate::theme::model_switch_notice_card(
                "settings-model-confirm",
                &notice,
                enabled,
                cx.listener(|this, _, _, cx| {
                    this.editor = None;
                    this.status.clear();
                    cx.notify();
                }),
                cx.listener(|this, _, _, cx| this.save_editor(cx)),
            )
            .into_any_element();
        }
        let action = match &editor.kind {
            EditorKind::AddKey => "Enter value…",
            EditorKind::ConfirmModel { .. } => "Confirm model change",
            EditorKind::CreateProfile => "Create profile",
            _ => "Save",
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(editor.title.clone()),
            )
            .children(editor.inputs.iter().cloned())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("cancel-editor", "Back", false, enabled).when(enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.editor = None;
                                this.status.clear();
                                cx.notify();
                            }))
                        }),
                    )
                    .child(
                        button("save-editor", action, true, enabled).when(enabled, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| this.save_editor(cx)))
                        }),
                    ),
            )
            .into_any_element()
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let input = |index| {
            editor
                .inputs
                .get(index)
                .map(|input: &Entity<Composer>| input.read(cx).content.clone())
                .unwrap_or_default()
        };
        let work = match &editor.kind {
            EditorKind::ReadOnly(_) => return,
            EditorKind::AddKey => {
                self.set_key(input(0), cx);
                return;
            }
            EditorKind::CreateProfile => Work::CreateProfile {
                name: input(0),
                clone_from: Some(input(1)).filter(|value| !value.trim().is_empty()),
            },
            EditorKind::Rename { id } => Work::RenameProfile {
                id: id.clone(),
                name: input(0),
            },
            EditorKind::Describe { id } => Work::DescribeProfile {
                id: id.clone(),
                text: input(0),
            },
            EditorKind::Soul { id, base } => Work::SaveSoul {
                name: id.clone(),
                base: base.clone(),
                content: input(0),
            },
            EditorKind::ConfirmModel { model, provider } => Work::SetModel {
                model: model.clone(),
                provider: provider.clone(),
                confirmed: true,
            },
        };
        self.perform(work, cx);
    }
}

fn work_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    work: impl Fn() -> Work + 'static,
    cx: &mut Context<Settings>,
) -> gpui::Stateful<gpui::Div> {
    button(id, label, selected, enabled).when(enabled, |b| {
        b.on_click(cx.listener(move |this, _, _, cx| this.perform(work(), cx)))
    })
}

fn url_button(
    id: &'static str,
    label: &'static str,
    raw: String,
    cx: &mut Context<Settings>,
) -> gpui::Stateful<gpui::Div> {
    let url = safe_external_browser_url(raw);
    button(id, label, false, url.is_some()).when_some(url, |b, url| {
        b.on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url)))
    })
}

fn group(title: &'static str, children: Result<Vec<AnyElement>, &String>) -> impl IntoElement {
    div()
        .id(title)
        .flex()
        .flex_col()
        .gap_2()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(match children {
            Ok(children) if children.is_empty() => div()
                .text_sm()
                .text_color(crate::theme::muted())
                .child("No entries")
                .into_any_element(),
            Ok(children) => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(children)
                .into_any_element(),
            Err(error) => div()
                .text_sm()
                .text_color(crate::theme::muted())
                .child(error.clone())
                .into_any_element(),
        })
}
