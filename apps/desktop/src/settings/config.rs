//! Settings ▸ Configuration: the selected profile's settings in the core's eight sections
//! (`crate::settings_config`, the core's `config_sections`), in the settings sketch's row
//! language: the sections as a card of rows, each opening its fields as a card with a switch, a
//! choice, a number, words or a list on the right. Edits in every section gather in one draft
//! that Save sends; a toolset wipe, Reset, Import and Export ask first, as on iOS. Nothing here
//! moves, so nothing needs a Reduce motion path.

use std::{collections::HashMap, path::PathBuf};

use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, Entity, FontWeight, PathPromptOptions, Pixels,
    Point, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};
use hermes_core::{
    ConfigFallbackModel, ConfigFieldKind, ConfigSectionId, config_fallback_models,
    settings::config::ConfigSchema,
};

use super::{ConfirmAction, Settings, backend::Work, field};
use crate::{
    composer::Composer,
    settings_config::{self, ConfigEditor, Confirmation, Edit, FieldRow},
    theme,
};

/// The enabled toolsets: written on Apply, as emptying them asks first.
const TOOLSETS: &str = "toolsets";
/// The most choices a menu of a field that takes typed text lists; typing narrows the rest.
const MENU_ROWS: usize = 30;
/// The sketch's page column.
const PAGE_WIDTH: f32 = 720.;

struct Input {
    editor: Entity<Composer>,
    /// The last edit read, so a cursor move or a click is not taken for one.
    revision: u64,
}

struct FallbackInput {
    provider: Entity<Composer>,
    model: Entity<Composer>,
    /// The entry's other keys, kept as they were.
    extra_json: String,
}

/// Configuration's state: the draft, the section open (none: the list of sections) and the open
/// section's fields.
pub(super) struct ConfigPage {
    editor: ConfigEditor,
    section: Option<ConfigSectionId>,
    /// The open section's rows as shown, read again when the draft or the filter changes.
    shown: Vec<FieldRow>,
    query: String,
    unsaved: bool,
    inputs: HashMap<String, Input>,
    fallback: Vec<FallbackInput>,
    fallback_revisions: Vec<u64>,
    /// Typed text a field did not take, and why.
    invalid: HashMap<String, String>,
    subscriptions: Vec<Subscription>,
}

/// Whether a field is typed into: words, a number, a list, or a choice that takes typed text.
fn takes_text(row: &FieldRow) -> bool {
    match row.kind {
        ConfigFieldKind::Integer { .. }
        | ConfigFieldKind::Decimal { .. }
        | ConfigFieldKind::Text
        | ConfigFieldKind::TextList => true,
        ConfigFieldKind::Choice => row.free_input,
        ConfigFieldKind::Toggle | ConfigFieldKind::FallbackModels => false,
    }
}

impl ConfigPage {
    fn new(
        json: String,
        schema: ConfigSchema,
        section: Option<ConfigSectionId>,
        query: String,
        cx: &mut Context<Settings>,
    ) -> Self {
        let mut page = Self {
            editor: ConfigEditor::new(json, schema),
            section: None,
            shown: Vec::new(),
            query,
            unsaved: false,
            inputs: HashMap::new(),
            fallback: Vec::new(),
            fallback_revisions: Vec::new(),
            invalid: HashMap::new(),
            subscriptions: Vec::new(),
        };
        page.open(section, cx);
        page
    }

    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.unsaved
    }

    /// Opens `section` (none: the list) with a field ready for each of its rows this gateway has,
    /// each showing the draft's value.
    fn open(&mut self, section: Option<ConfigSectionId>, cx: &mut Context<Settings>) {
        self.section = section;
        self.inputs.clear();
        self.fallback.clear();
        self.invalid.clear();
        self.subscriptions.clear();
        for row in section.map(|s| self.editor.rows(s)).unwrap_or_default() {
            if row.kind == ConfigFieldKind::FallbackModels {
                for entry in config_fallback_models(self.editor.value_json(&row.key)) {
                    self.add_fallback(entry, cx);
                }
            } else if takes_text(&row) {
                let placeholder = match row.kind {
                    ConfigFieldKind::TextList => "Comma-separated",
                    _ => "Not set",
                };
                let editor = field(placeholder, &row.text, cx);
                let key = row.key.clone();
                self.subscriptions
                    .push(cx.observe(&editor, move |this, _, cx| this.config_typed(&key, cx)));
                let revision = editor.read(cx).content_revision;
                self.inputs.insert(row.key, Input { editor, revision });
            }
        }
        self.refresh();
    }

    fn add_fallback(&mut self, entry: ConfigFallbackModel, cx: &mut Context<Settings>) {
        let provider = field("Provider", &entry.provider, cx);
        let model = field("Model", &entry.model, cx);
        for input in [&provider, &model] {
            self.fallback_revisions
                .push(input.read(cx).content_revision);
            self.subscriptions
                .push(cx.observe(input, |this, _, cx| this.config_fallback_typed(cx)));
        }
        self.fallback.push(FallbackInput {
            provider,
            model,
            extra_json: entry.extra_json,
        });
    }

    /// Reads the open section's rows and whether anything is unsaved: when the draft or the
    /// filter changes, never per frame.
    fn refresh(&mut self) {
        self.unsaved = self.editor.has_unsaved_changes();
        self.shown = self
            .section
            .map(|section| self.editor.fields(section, &self.query))
            .unwrap_or_default();
    }

    /// Takes an edit's outcome: a refused one keeps its reason by the field; a question goes back.
    fn settle(&mut self, key: &str, edit: Edit) -> Option<Confirmation> {
        match edit {
            Edit::Applied => {
                self.invalid.remove(key);
                self.refresh();
                None
            }
            Edit::Invalid(why) => {
                self.invalid.insert(key.to_owned(), why);
                None
            }
            Edit::Confirm(confirmation) => Some(confirmation),
        }
    }

    fn fallback_rows(&self, cx: &Context<Settings>) -> Vec<ConfigFallbackModel> {
        self.fallback
            .iter()
            .map(|row| ConfigFallbackModel {
                provider: row.provider.read(cx).content.clone(),
                model: row.model.read(cx).content.clone(),
                extra_json: row.extra_json.clone(),
            })
            .collect()
    }
}

impl Settings {
    /// A read of the profile, in the section that was open. After a write the draft starts again
    /// from it; a Reload keeps unsaved edits (`ConfigEditor::reread`).
    pub(super) fn config_loaded(
        &mut self,
        json: String,
        schema: ConfigSchema,
        after_write: bool,
        cx: &mut Context<Self>,
    ) {
        if !after_write && let Some(page) = self.config.as_mut() {
            page.editor.reread(json, schema);
            let section = page.section;
            page.open(section, cx);
            return;
        }
        let section = self.config.as_ref().and_then(|page| page.section);
        let query = self.filter.read(cx).content.clone();
        self.config = Some(ConfigPage::new(json, schema, section, query, cx));
    }

    /// Shows the draft's values in every field again (Discard, a declined question).
    pub(super) fn config_restore(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.config.as_mut() {
            let section = page.section;
            page.open(section, cx);
        }
    }

    pub(super) fn config_filter_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).content.clone();
        if let Some(page) = self.config.as_mut()
            && page.query != query
        {
            page.query = query;
            page.refresh();
        }
    }

    fn config_open(&mut self, section: Option<ConfigSectionId>, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |field, cx| field.restore_draft(String::new(), cx));
        if let Some(page) = self.config.as_mut() {
            page.query.clear();
            page.open(section, cx);
        }
        cx.notify();
    }

    /// A field's text changed: valid text reaches the draft as it is typed, so Save takes the
    /// field being edited; a number that does not fit waits by its field with the reason.
    fn config_typed(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        let Some(input) = page.inputs.get_mut(key) else {
            return;
        };
        let (revision, text) = {
            let editor = input.editor.read(cx);
            (editor.content_revision, editor.content.clone())
        };
        if revision == input.revision {
            return;
        }
        input.revision = revision;
        let Some(row) = page.editor.row_of(key) else {
            return;
        };
        let edit = match row.kind {
            ConfigFieldKind::Integer { .. } | ConfigFieldKind::Decimal { .. } => {
                page.editor.set_number(key, &row.kind, &text)
            }
            ConfigFieldKind::TextList if key == TOOLSETS => return cx.notify(),
            ConfigFieldKind::TextList => page.editor.set_list(key, &text),
            _ => page.editor.set_text(key, &text),
        };
        page.settle(key, edit);
        cx.notify();
    }

    /// A fallback model's provider or model changed: the complete rows reach the draft.
    fn config_fallback_typed(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        let revisions: Vec<u64> = page
            .fallback
            .iter()
            .flat_map(|row| [&row.provider, &row.model])
            .map(|input| input.read(cx).content_revision)
            .collect();
        if revisions == page.fallback_revisions {
            return;
        }
        page.fallback_revisions = revisions;
        self.config_write_fallback(cx);
    }

    fn config_write_fallback(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        let rows = page.fallback_rows(cx);
        let edit = page.editor.set_fallback_models("fallback_providers", rows);
        page.settle("fallback_providers", edit);
        cx.notify();
    }

    fn config_add_fallback(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.config.as_mut() {
            page.add_fallback(
                ConfigFallbackModel {
                    provider: String::new(),
                    model: String::new(),
                    extra_json: "{}".into(),
                },
                cx,
            );
        }
        cx.notify();
    }

    fn config_remove_fallback(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        if index < page.fallback.len() {
            page.fallback.remove(index);
            page.fallback_revisions.drain(index * 2..index * 2 + 2);
        }
        self.config_write_fallback(cx);
    }

    fn config_toggle(&mut self, key: String, on: bool, cx: &mut Context<Self>) {
        if let Some(page) = self.config.as_mut() {
            let edit = page.editor.set_toggle(&key, on);
            page.settle(&key, edit);
        }
        cx.notify();
    }

    fn config_choose(&mut self, key: String, option: String, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        let edit = page.editor.set_text(&key, &option);
        page.settle(&key, edit);
        // A field that takes typed text shows the choice.
        if let Some(input) = page.inputs.get_mut(&key) {
            input
                .editor
                .update(cx, |editor, cx| editor.restore_draft(option, cx));
            input.revision = input.editor.read(cx).content_revision;
        }
        cx.notify();
    }

    /// The choices of `key` as a menu where it was pressed; a field that takes typed text lists
    /// those its text names (all while it holds a whole choice), at most `MENU_ROWS`.
    fn config_open_choices(
        &mut self,
        key: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(page) = self.config.as_ref() else {
            return;
        };
        let Some(row) = page.shown.iter().find(|row| row.key == key) else {
            return;
        };
        let typed = row.text.trim().to_lowercase();
        let narrow = row.free_input && !row.options.iter().any(|o| o.to_lowercase() == typed);
        let matching: Vec<&String> = row
            .options
            .iter()
            .filter(|option| !narrow || option.to_lowercase().contains(&typed))
            .collect();
        let limit = if row.free_input {
            MENU_ROWS
        } else {
            usize::MAX
        };
        let this = cx.entity().downgrade();
        let mut entries: Vec<theme::MenuEntry> = matching
            .iter()
            .take(limit)
            .map(|option| {
                let (this, key, option) = (this.clone(), key.clone(), (*option).clone());
                let icon = if option == row.text {
                    "circle-check"
                } else {
                    "circle"
                };
                theme::entry(
                    icon,
                    settings_config::option_label(&key, &option),
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.config_choose(key.clone(), option.clone(), cx)
                        });
                    },
                )
            })
            .collect();
        if matching.len() > limit {
            entries
                .push(theme::entry("search", "Type to narrow the list", |_, _| {}).enabled(false));
        }
        theme::open_menu(position, entries, window, cx);
    }

    /// Writes the toolsets typed: emptying them asks first.
    fn config_apply_list(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_mut() else {
            return;
        };
        let Some(input) = page.inputs.get_mut(&key) else {
            return;
        };
        let text = input.editor.read(cx).content.clone();
        input.revision = input.editor.read(cx).content_revision;
        let edit = page.editor.set_list(&key, &text);
        if let Some(confirmation) = page.settle(&key, edit) {
            self.config_ask(confirmation, window, cx);
        }
        cx.notify();
    }

    fn config_save(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.config.as_ref() else {
            return;
        };
        let work = Work::SaveConfig {
            base: page.editor.baseline().to_owned(),
            draft: page.editor.draft().to_owned(),
            clear_confirmed: false,
        };
        self.perform(work, cx);
    }

    fn config_discard(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.config.as_mut() {
            page.editor.discard();
        }
        self.config_restore(cx);
        self.status.clear();
        self.error = false;
        cx.notify();
    }

    fn config_ask(
        &mut self,
        confirmation: Confirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, detail, accept) = (
            confirmation.title(),
            confirmation.message(),
            confirmation.confirm_label(),
        );
        self.confirm(
            window,
            title,
            &detail,
            accept,
            ConfirmAction::Config(confirmation),
            cx,
        );
    }

    /// A question answered yes, for the profile it was asked about (`run_confirm_action` checks).
    pub(super) fn config_confirmed(&mut self, confirmation: Confirmation, cx: &mut Context<Self>) {
        match confirmation {
            Confirmation::WipeToolsets { next } => {
                let Some(page) = self.config.as_mut() else {
                    return;
                };
                let base = page.editor.baseline().to_owned();
                page.editor.apply_confirmed(next.clone());
                page.refresh();
                self.perform(
                    Work::SaveConfig {
                        base,
                        draft: next,
                        clear_confirmed: true,
                    },
                    cx,
                );
            }
            Confirmation::ResetToDefaults => self.perform(Work::ResetConfig, cx),
            Confirmation::Import { json, .. } => self.perform(Work::ImportConfig(json), cx),
            Confirmation::Export => self.perform(Work::ExportConfig, cx),
        }
    }

    /// Picks a file, checks it, then asks before it is written, for the profile shown when the
    /// picker opened.
    fn config_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (attempt, target) = (self.attempt, self.target());
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = selection.await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    if this.attempt != attempt || this.target() != target || this.config.is_none() {
                        return;
                    }
                    let path = match result {
                        Ok(paths) => paths.and_then(|paths| paths.into_iter().next()),
                        Err(_) => {
                            this.status =
                                "Could not import configuration: no file picker is available."
                                    .into();
                            this.error = true;
                            return cx.notify();
                        }
                    };
                    let Some(path) = path else {
                        return;
                    };
                    let checked = settings_config::read_import_file(&path).and_then(|raw| {
                        this.config
                            .as_ref()
                            .map_or(Err(String::new()), |page| page.editor.import(raw))
                    });
                    match checked {
                        Ok(confirmation) => this.config_ask(confirmation, window, cx),
                        Err(error) => {
                            this.status = error;
                            this.error = true;
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    /// The profile's own settings came back: they go to the file the user names, readable by them
    /// alone, and are never shown.
    pub(super) fn config_exported(&mut self, json: String, cx: &mut Context<Self>) {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let directory = if home.join("Downloads").is_dir() {
            home.join("Downloads")
        } else {
            home
        };
        let name = settings_config::export_file_name(&self.profile);
        let selection = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(result) = selection.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let outcome = match result {
                    Ok(Some(path)) => settings_config::write_private(&path, &json)
                        .map(|()| "Exported configuration.".to_owned()),
                    Ok(None) => return,
                    Err(_) => {
                        Err("Could not export configuration: no file picker is available.".into())
                    }
                };
                (this.status, this.error) = match outcome {
                    Ok(note) => (note, false),
                    Err(error) => (error, true),
                };
                cx.notify();
            });
        })
        .detach();
    }

    // MARK: - Drawing

    pub(super) fn config_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = self.config.as_ref() else {
            return div().into_any_element();
        };
        let enabled = self.interactive();
        let mut groups: Vec<AnyElement> = Vec::new();
        let Some(section) = page.section else {
            if page.unsaved {
                groups.push(self.config_unsaved(enabled, cx));
            }
            let sections = settings_config::sections().map(|section| {
                nav_row(
                    ("config-section", section as usize),
                    settings_config::section_title(section),
                    enabled,
                )
                .when(enabled, |row| {
                    row.on_click(
                        cx.listener(move |this, _, _, cx| this.config_open(Some(section), cx)),
                    )
                })
                .into_any_element()
            });
            groups.push(group(
                None,
                card(sections),
                Some(settings_config::SECTIONS_NOTE),
            ));
            let actions = [
                action_row("config-export", "Export…", false, enabled).when(enabled, |row| {
                    row.on_click(cx.listener(|this, _, window, cx| {
                        this.config_ask(Confirmation::Export, window, cx)
                    }))
                }),
                action_row("config-import", "Import…", false, enabled).when(enabled, |row| {
                    row.on_click(cx.listener(|this, _, window, cx| this.config_import(window, cx)))
                }),
                action_row("config-reset", "Reset to Defaults…", true, enabled).when(
                    enabled,
                    |row| {
                        row.on_click(cx.listener(|this, _, window, cx| {
                            this.config_ask(Confirmation::ResetToDefaults, window, cx)
                        }))
                    },
                ),
            ];
            groups.push(group(
                None,
                card(actions.into_iter().map(IntoElement::into_any_element)),
                None,
            ));
            return column(groups);
        };

        let back = div()
            .id("config-back")
            .role(gpui::Role::Button)
            .aria_label("Configuration")
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .text_size(px(13.))
            .text_color(theme::muted())
            .when(enabled, |back| {
                back.focusable()
                    .tab_stop(true)
                    .focus_visible(|style| style.border_2().border_color(theme::accent()))
                    .cursor_pointer()
                    .hover(|back| back.text_color(theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.config_open(None, cx)))
            })
            .child(theme::icon("arrow-left", 14., theme::muted()))
            .child("Configuration");
        groups.push(back.into_any_element());
        groups.push(self.filter.clone().into_any_element());
        if page.unsaved {
            groups.push(self.config_unsaved(enabled, cx));
        }
        let title = SharedString::from(settings_config::section_title(section));
        if page.shown.is_empty() {
            let empty = if page.query.trim().is_empty() {
                "This gateway has none of this section's settings."
            } else {
                "No settings in this section match."
            };
            groups.push(group(
                Some(title),
                card([note(empty).py(px(14.)).into_any_element()]),
                None,
            ));
        } else {
            let rows = page
                .shown
                .iter()
                .map(|row| self.config_row(page, row, enabled, cx));
            groups.push(group(Some(title), card(rows), None));
        }
        column(groups)
    }

    /// Unsaved edits: Save sends them all, Discard drops them all.
    fn config_unsaved(&self, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let saving = self.in_flight;
        let row = row(
            "Unsaved changes",
            Some(settings_config::UNSAVED_NOTE.into()),
        )
        .child(
            pill("config-discard", "Discard Changes", false, enabled).when(enabled, |pill| {
                pill.on_click(cx.listener(|this, _, _, cx| this.config_discard(cx)))
            }),
        )
        .child(
            pill(
                "config-save",
                if saving { "Saving…" } else { "Save Changes" },
                true,
                enabled,
            )
            .when(enabled, |pill| {
                pill.on_click(cx.listener(|this, _, _, cx| this.config_save(cx)))
            }),
        );
        card([row.into_any_element()]).into_any_element()
    }

    fn config_row(
        &self,
        page: &ConfigPage,
        row: &FieldRow,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = row.key.clone();
        let id = SharedString::from(format!("config-{}", row.key));
        let subtitle = row.description.clone().map(SharedString::from);
        match row.kind {
            ConfigFieldKind::Toggle => {
                let on = row.on;
                switch_row(id, row.label.clone(), subtitle, on, enabled)
                    .when(enabled, |line| {
                        line.on_click(cx.listener(move |this, _, _, cx| {
                            this.config_toggle(key.clone(), !on, cx)
                        }))
                    })
                    .into_any_element()
            }
            ConfigFieldKind::Choice if !row.free_input => {
                let label = row.label.clone();
                self::row(row.label.clone(), subtitle)
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(label))
                    .when(enabled, |line| {
                        line.focusable()
                            .tab_stop(true)
                            .focus_visible(|style| style.border_2().border_color(theme::accent()))
                            .cursor_pointer()
                            .hover(|line| line.bg(theme::hover()))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.config_open_choices(key.clone(), event.position(), window, cx)
                            }))
                    })
                    .when(!enabled, |line| {
                        line.aria_description("Disabled").opacity(0.5)
                    })
                    .child(value(settings_config::option_label(&row.key, &row.text)))
                    .child(theme::icon("chevron-down", 14., theme::faint()))
                    .into_any_element()
            }
            ConfigFieldKind::FallbackModels => self.config_fallback(page, row, enabled, cx),
            _ => {
                let Some(input) = page.inputs.get(&row.key) else {
                    return div().into_any_element();
                };
                let width = match row.kind {
                    ConfigFieldKind::Integer { .. } | ConfigFieldKind::Decimal { .. } => 140.,
                    _ => 300.,
                };
                let typed = input.editor.read(cx).content.clone();
                let mut line = self::row(row.label.clone(), subtitle)
                    .child(div().w(px(width)).flex_none().child(input.editor.clone()));
                if row.kind == ConfigFieldKind::Choice && !row.options.is_empty() {
                    line = line.child(
                        theme::icon_button(
                            SharedString::from(format!("config-choose-{}", row.key)),
                            "chevrons-up-down",
                            "Choose",
                            false,
                            enabled,
                        )
                        .when(enabled, |button| {
                            button.on_click(cx.listener(
                                move |this, event: &ClickEvent, window, cx| {
                                    this.config_open_choices(
                                        key.clone(),
                                        event.position(),
                                        window,
                                        cx,
                                    )
                                },
                            ))
                        }),
                    );
                } else if row.key == TOOLSETS {
                    let ready = enabled && typed != row.text;
                    line = line.child(pill("config-apply-toolsets", "Apply", false, ready).when(
                        ready,
                        |pill| {
                            pill.on_click(cx.listener(move |this, _, window, cx| {
                                this.config_apply_list(key.clone(), window, cx)
                            }))
                        },
                    ));
                }
                match page.invalid.get(&row.key) {
                    Some(why) => div()
                        .flex()
                        .flex_col()
                        .child(line)
                        .child(
                            div()
                                .px(px(14.))
                                .pb(px(10.))
                                .text_size(px(12.5))
                                .text_color(theme::danger())
                                .child(why.clone()),
                        )
                        .into_any_element(),
                    None => line.into_any_element(),
                }
            }
        }
    }

    /// `fallback-models-field.tsx`: provider and model rows, tried in order when the main model
    /// fails. Only complete rows are saved; a half-filled row waits here.
    fn config_fallback(
        &self,
        page: &ConfigPage,
        row: &FieldRow,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entries = page.fallback.iter().enumerate().map(|(index, entry)| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(entry.provider.clone()))
                .child(div().flex_1().min_w_0().child(entry.model.clone()))
                .child(
                    pill(("config-fallback-remove", index), "Remove", false, enabled).when(
                        enabled,
                        |pill| {
                            pill.on_click(cx.listener(move |this, _, _, cx| {
                                this.config_remove_fallback(index, cx)
                            }))
                        },
                    ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(11.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(row.label.clone())
                    .when_some(row.description.clone(), |text, description| {
                        text.child(subtitle(description))
                    }),
            )
            .children(entries)
            .child(div().flex().child(
                pill("config-fallback-add", "Add Fallback Model", false, enabled).when(
                    enabled,
                    |pill| {
                        pill.on_click(cx.listener(|this, _, _, cx| this.config_add_fallback(cx)))
                    },
                ),
            ))
            .into_any_element()
    }
}

// MARK: - The sketch's row language (`settings.html`)

/// The page's column: its groups, 22 px apart.
fn column(groups: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .max_w(px(PAGE_WIDTH))
        .flex()
        .flex_col()
        .gap(px(22.))
        .children(groups)
        .into_any_element()
}

/// A group: its heading (if any), its card, and a note under it (if any).
fn group(title: Option<SharedString>, card: Div, under: Option<&'static str>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .when_some(title, |group, title| {
            group.child(
                div()
                    .px(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::muted())
                    .child(title),
            )
        })
        .child(card)
        .when_some(under, |group, under| group.child(note(under)))
        .into_any_element()
}

/// Muted words under a card.
fn note(text: &'static str) -> Div {
    div()
        .px(px(6.))
        .text_size(px(12.))
        .text_color(theme::muted())
        .child(text)
}

fn subtitle(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(theme::muted())
        .child(text.into())
}

/// A card: its rows on SURFACE, a hairline between them from the rows' text edge.
fn card(rows: impl IntoIterator<Item = AnyElement>) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .bg(theme::surface())
        .rounded(px(14.))
        .overflow_hidden();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(div().ml(px(14.)).h(px(1.)).bg(theme::border()));
        }
        card = card.child(row);
    }
    card
}

/// A row: its title and the line under it; what sits on its right is added as children.
fn row(title: impl Into<SharedString>, under: Option<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(11.))
        .min_h(px(48.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title.into())
                .when_some(under, |text, under| text.child(subtitle(under))),
        )
}

/// A row's value, on its right.
fn value(text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .max_w(px(300.))
        .overflow_hidden()
        .text_size(px(13.))
        .text_color(theme::muted())
        .child(text.into())
}

/// A row that opens a page: its title and a chevron.
fn nav_row(id: impl Into<ElementId>, title: &'static str, enabled: bool) -> Stateful<Div> {
    row(title, None)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(title)
        .when(enabled, |row| {
            row.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|row| row.bg(theme::hover()))
        })
        .when(!enabled, |row| {
            row.aria_description("Disabled").opacity(0.5)
        })
        .child(theme::icon("chevron-right", 16., theme::faint()))
}

/// A row that is a button; a destructive one in DANGER.
fn action_row(
    id: &'static str,
    title: &'static str,
    destructive: bool,
    enabled: bool,
) -> Stateful<Div> {
    row(title, None)
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(title)
        .when(destructive, |row| row.text_color(theme::danger()))
        .when(enabled, |row| {
            row.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|row| row.bg(theme::hover()))
        })
        .when(!enabled, |row| {
            row.aria_description("Disabled").opacity(0.5)
        })
}

/// The sketch's switch: SUCCESS when on, SURFACE_ALT with a hairline when off, a white knob.
fn switch(on: bool) -> Div {
    div()
        .flex_none()
        .w(px(44.))
        .h(px(26.))
        .rounded(px(13.))
        .flex()
        .items_center()
        .when(on, |track| {
            track.p(px(3.)).bg(theme::success()).justify_end()
        })
        .when(!on, |track| {
            track
                .p(px(2.))
                .bg(theme::surface_alt())
                .border_1()
                .border_color(theme::border())
        })
        .child(
            div()
                .size(px(20.))
                .rounded_full()
                .bg(gpui::white())
                .shadow_sm(),
        )
}

/// A row that is a switch: the whole row turns it on or off.
fn switch_row(
    id: impl Into<ElementId>,
    title: String,
    under: Option<SharedString>,
    on: bool,
    enabled: bool,
) -> Stateful<Div> {
    row(title.clone(), under)
        .id(id)
        .role(gpui::Role::Switch)
        .aria_label(SharedString::from(title))
        .aria_toggled(if on {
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
        .when(!enabled, |row| {
            row.aria_description("Disabled").opacity(0.5)
        })
        .child(switch(on))
}

/// The sketch's pill button: the accent for the main action, SURFACE_ALT otherwise.
fn pill(
    id: impl Into<ElementId>,
    label: &'static str,
    primary: bool,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex_none()
        .px(px(14.))
        .py(px(7.))
        .rounded_full()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(primary, |pill| {
            pill.bg(theme::accent()).text_color(theme::on_accent())
        })
        .when(!primary, |pill| {
            pill.bg(theme::surface_alt()).text_color(theme::text())
        })
        .when(enabled, |pill| {
            pill.focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|pill| pill.opacity(0.85))
        })
        .when(!enabled, |pill| {
            pill.aria_description("Disabled").opacity(0.5)
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use hermes_core::settings::config::ConfigFieldSchema;
    use tokio::sync::mpsc;

    use super::*;
    use crate::{gateway::Request, settings::backend::Data, settings_nav::Page};

    fn device() -> crate::settings::DeviceSettings {
        crate::settings::DeviceSettings {
            hide_nous_models: false,
            notifications: crate::settings_device::NotificationPrefs::default(),
            bot_relay: false,
            cache_dir: std::env::temp_dir()
                .join(format!("hermes-settings-config-{}", std::process::id())),
        }
    }

    fn schema() -> ConfigSchema {
        let field = |key: &str, field_type: &str, options: &[&str]| ConfigFieldSchema {
            key: key.into(),
            field_type: field_type.into(),
            category: "general".into(),
            description: None,
            options: options.iter().map(|o| (*o).to_owned()).collect(),
            searchable: false,
            clearable: false,
        };
        ConfigSchema {
            fields: vec![
                field("approvals.mode", "select", &["manual", "smart", "off"]),
                field("approvals.timeout", "number", &[]),
                field("dashboard.basic_auth.password", "string", &[]),
                field("toolsets", "list", &[]),
            ],
            category_order: Vec::new(),
        }
    }

    const DOCUMENT: &str = r#"{"approvals":{"mode":"smart","timeout":120},"dashboard":{"basic_auth":{"password":"hunter2"}},"toolsets":["web"]}"#;

    #[gpui::test]
    fn a_section_edits_one_draft_that_save_sends_and_a_stale_read_is_dropped(
        cx: &mut TestAppContext,
    ) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        let first = window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                settings.connected_gateway = Some("g1".into());
                settings.page = Page::Config;
                settings.perform(Work::Load, cx);
                let first = settings.attempt;
                settings.received(
                    first,
                    Ok(Data::Config {
                        json: DOCUMENT.into(),
                        schema: schema(),
                    }),
                    cx,
                );
                settings.config_open(Some(ConfigSectionId::Safety), cx);
                let page = settings.config.as_ref().unwrap();
                let keys: Vec<&str> = page.shown.iter().map(|row| row.key.as_str()).collect();
                assert_eq!(
                    keys,
                    ["approvals.mode", "approvals.timeout"],
                    "only the table's keys"
                );
                settings.config_choose("approvals.mode".into(), "manual".into(), cx);
                assert!(settings.has_unsaved_config_edits());
                // A fraction for a whole-number field waits by it; the draft keeps its number.
                let timeout = settings.config.as_ref().unwrap().inputs["approvals.timeout"]
                    .editor
                    .clone();
                timeout.update(cx, |field, cx| field.restore_draft("2.5".into(), cx));
                first
            })
        });
        window_cx.run_until_parked();
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                let page = settings.config.as_ref().unwrap();
                assert_eq!(
                    page.invalid.get("approvals.timeout").map(String::as_str),
                    Some("Enter a whole number.")
                );
                assert!(page.editor.draft().contains("\"timeout\":120"));
                let timeout = page.inputs["approvals.timeout"].editor.clone();
                timeout.update(cx, |field, cx| field.restore_draft("45".into(), cx));
            })
        });
        window_cx.run_until_parked();
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                assert!(settings.config.as_ref().unwrap().invalid.is_empty());
                while rx.try_recv().is_ok() {}
                settings.config_save(cx);
                let Ok(Request::Settings {
                    work:
                        Work::SaveConfig {
                            draft,
                            clear_confirmed,
                            ..
                        },
                    ..
                }) = rx.try_recv()
                else {
                    panic!("Save sends the draft")
                };
                assert!(!clear_confirmed);
                assert!(
                    draft.contains("\"mode\":\"manual\"") && draft.contains("\"timeout\":45"),
                    "{draft}"
                );
                // The first read's answer, arriving late, does not replace the draft.
                settings.received(
                    first,
                    Ok(Data::Config {
                        json: "{}".into(),
                        schema: schema(),
                    }),
                    cx,
                );
                assert!(
                    settings
                        .config
                        .as_ref()
                        .unwrap()
                        .editor
                        .draft()
                        .contains("\"timeout\":45")
                );
            })
        });
    }

    #[gpui::test]
    fn emptying_the_toolsets_asks_first_and_a_no_shows_them_again(cx: &mut TestAppContext) {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) =
            cx.add_window_view(move |_window, cx| Settings::new(tx, device(), cx));
        window_cx.update(|_, cx| {
            view.update(cx, |settings, cx| {
                settings.connected_gateway = Some("g1".into());
                settings.page = Page::Config;
                settings.perform(Work::Load, cx);
                let id = settings.attempt;
                settings.received(
                    id,
                    Ok(Data::Config {
                        json: DOCUMENT.into(),
                        schema: schema(),
                    }),
                    cx,
                );
                settings.config_open(Some(ConfigSectionId::Advanced), cx);
                let toolsets = settings.config.as_ref().unwrap().inputs[TOOLSETS]
                    .editor
                    .clone();
                toolsets.update(cx, |field, cx| field.restore_draft(String::new(), cx));
            })
        });
        window_cx.run_until_parked();
        window_cx.update(|window, cx| {
            view.update(cx, |settings, cx| {
                assert!(
                    !settings.has_unsaved_config_edits(),
                    "toolsets wait for Apply"
                );
                settings.config_apply_list(TOOLSETS.into(), window, cx);
                let prompt = settings.confirm_prompt.as_ref().expect("a wipe asks first");
                assert_eq!(prompt.title, "Clear all enabled toolsets?");
                assert!(
                    settings
                        .config
                        .as_ref()
                        .unwrap()
                        .editor
                        .draft()
                        .contains("\"web\"")
                );
                assert!(settings.close_confirm(window, cx));
                let toolsets = &settings.config.as_ref().unwrap().inputs[TOOLSETS].editor;
                assert_eq!(
                    toolsets.read(cx).content,
                    "web",
                    "the stored toolsets show again"
                );
            })
        });
    }
}
