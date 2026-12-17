//! Completion under the composer, as the Swift app has it: `/command` names, and the `@` word
//! being typed (bots to mention, then paths on the gateway). Arrows move, Tab or Return take
//! the highlighted one, Escape closes. The triggers come from the core's composer rules.

use std::time::Duration;

use gpui::{AnyElement, Context, Focusable, SharedString, Window, div, prelude::*, px};
use hermes_core::{
    composer::{CompletionTrigger, completion_trigger_apply},
    models::CompletionItem,
};

use super::Desktop;
use crate::{composing::ComposeWork, theme};

/// Rows shown at once.
const SHOWN: usize = 8;

pub struct Completion {
    icon: &'static str,
    label: String,
    detail: String,
    /// The composer's whole text once taken.
    text: String,
}

/// The text with the word being typed swapped for a mention.
fn mention(text: &str, insert: &str) -> String {
    let start = text.rfind(char::is_whitespace).map(|i| i + 1).unwrap_or(0);
    format!("{}{insert} ", &text[..start])
}

fn path_completions(word: &str, text: &str, items: &[CompletionItem]) -> Vec<Completion> {
    items
        .iter()
        .map(|item| Completion {
            icon: if item.text.ends_with('/') {
                "folder"
            } else {
                "file-text"
            },
            label: item.display.clone().unwrap_or_else(|| item.text.clone()),
            detail: item.meta.clone().unwrap_or_default(),
            text: completion_trigger_apply(
                CompletionTrigger::Path(word.into()),
                item.text.clone(),
                text.into(),
            ),
        })
        .collect()
}

impl Desktop {
    /// Called whenever the composer changes.
    pub(super) fn refresh_completions(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).content.clone();
        if text == self.completion_for {
            return;
        }
        self.completion_for = text.clone();
        self.completions.clear();
        self.completion_index = 0;
        self.completion_generation = self.completion_generation.wrapping_add(1);
        if self.session.is_none() {
            return;
        }
        match CompletionTrigger::detect(&text) {
            Some(CompletionTrigger::Slash(prefix)) if self.chat.attachments.is_empty() => {
                // A command typed in full is sent, not completed.
                if self.commands.iter().any(|(name, _)| *name == prefix) {
                    return;
                }
                self.completions = self
                    .commands
                    .iter()
                    .filter(|(name, _)| name.starts_with(&prefix))
                    .take(SHOWN)
                    .map(|(name, description)| Completion {
                        icon: "command",
                        label: name.clone(),
                        detail: description.clone(),
                        text: completion_trigger_apply(
                            CompletionTrigger::Slash(prefix.clone()),
                            name.clone(),
                            text.clone(),
                        ),
                    })
                    .collect();
            }
            Some(CompletionTrigger::Path(word)) => {
                self.completions = self
                    .mention_suggestions(&text)
                    .into_iter()
                    .map(|(insert, meta)| Completion {
                        icon: "bot",
                        text: mention(&text, &insert),
                        label: insert,
                        detail: meta,
                    })
                    .collect();
                self.complete_paths_soon(word, cx);
            }
            _ => {}
        }
    }

    /// Asks the gateway once typing pauses.
    fn complete_paths_soon(&mut self, word: String, cx: &mut Context<Self>) {
        let generation = self.completion_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.completion_generation == generation {
                    this.compose(ComposeWork::Paths(word), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn paths_completed(&mut self, word: String, items: Vec<CompletionItem>) {
        let text = self.completion_for.clone();
        // Late answers for a word no longer being typed are dropped.
        if CompletionTrigger::detect(&text) != Some(CompletionTrigger::Path(word.clone())) {
            return;
        }
        let room = SHOWN.saturating_sub(self.completions.len());
        self.completions.extend(
            path_completions(&word, &text, &items)
                .into_iter()
                .take(room),
        );
    }

    pub(super) fn move_completion(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.completions.len() as isize;
        if count > 0 {
            self.completion_index =
                (self.completion_index as isize + step).rem_euclid(count) as usize;
            cx.notify();
        }
    }

    pub(super) fn take_completion(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.completions.get(index).map(|c| c.text.clone()) else {
            return;
        };
        self.completions.clear();
        self.composer.update(cx, |input, cx| {
            input.replace_all_undoable(text, Some(window), cx);
            window.focus(&input.focus_handle(cx), cx);
        });
        cx.notify();
    }

    pub(super) fn completion_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.completions.is_empty() {
            return None;
        }
        let rows = self
            .completions
            .iter()
            .enumerate()
            .map(|(index, completion)| {
                let chosen = index == self.completion_index;
                div()
                    .id(("completion", index))
                    .px_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(chosen, |row| row.bg(theme::accent_soft()))
                    .when(!chosen, |row| row.hover(|row| row.bg(theme::hover())))
                    .child(theme::icon(completion.icon, 13., theme::muted()))
                    .child(
                        div()
                            .flex_none()
                            .child(SharedString::from(completion.label.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme::muted())
                            .child(completion.detail.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.take_completion(index, window, cx)
                    }))
            });
        // Floats above the composer instead of pushing the chat up.
        Some(
            theme::floating(
                gpui::Anchor::BottomLeft,
                gpui::point(px(0.), px(-2.)),
                div().w(px(500.)).children(rows),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use tokio::sync::mpsc;

    #[gpui::test]
    fn completion_and_slash_prefill_preserve_composer_undo_history(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (view, window_cx) = cx.add_window_view(move |window, cx| {
            let mut desktop = Desktop::new(path, Some(window), cx);
            desktop.requests = tx;
            desktop.connected = true;
            desktop.session = Some(("s-1".into(), "default".into()));
            desktop.commands = vec![("/model".into(), "Switch model".into())];
            desktop
        });

        // Focus the chat composer and type a partial `/` trigger through the real text input path.
        let composer = view.read_with(window_cx, |desktop, _| desktop.composer.clone());
        window_cx.update(|window, cx| {
            let focus = composer.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            composer.update(cx, |input, cx| {
                gpui::EntityInputHandler::replace_text_in_range(input, None, "/mo", window, cx);
            });
            view.update(cx, |desktop, cx| {
                desktop.refresh_completions(cx);
                assert!(
                    !desktop.completions.is_empty(),
                    "typing `/mo` should offer `/model` completion"
                );
                desktop.take_completion(0, window, cx);
            });
        });
        window_cx.run_until_parked();

        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model "
        );

        // Apply a slash prefill on top of existing text as an undoable step too, passing the
        // window through so IME text-input notifications run.
        window_cx.update(|window, cx| {
            view.update(cx, |desktop, cx| {
                desktop.apply_slash(
                    Ok(crate::slash::Outcome::Prefill("sonnet ".into())),
                    Some(window),
                    cx,
                );
            });
        });
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet "
        );

        // Now type an `@` path trigger and accept a path completion.
        window_cx.update(|window, cx| {
            composer.update(cx, |input, cx| {
                gpui::EntityInputHandler::replace_text_in_range(input, None, "@sr", window, cx);
            });
            view.update(cx, |desktop, cx| {
                desktop.refresh_completions(cx);
                desktop.paths_completed(
                    "sr".into(),
                    vec![CompletionItem {
                        text: "src/main.rs".into(),
                        display: None,
                        meta: None,
                        kind: None,
                    }],
                );
                desktop.take_completion(0, window, cx);
            });
        });
        window_cx.run_until_parked();
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet @src/main.rs"
        );

        // Dispatch real Undo actions: reverts `@` completion -> typed `@sr` -> slash prefill
        // -> `/` completion -> typed `/mo`.
        window_cx.dispatch_action(crate::composer::Undo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet @sr"
        );
        window_cx.dispatch_action(crate::composer::Undo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet "
        );
        window_cx.dispatch_action(crate::composer::Undo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model "
        );
        window_cx.dispatch_action(crate::composer::Undo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/mo"
        );
        window_cx.dispatch_action(crate::composer::Undo);
        assert_eq!(composer.read_with(window_cx, |c, _| c.content.clone()), "");

        // Dispatch real Redo actions back through completion, prefill, and `@` completion.
        window_cx.dispatch_action(crate::composer::Redo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/mo"
        );
        window_cx.dispatch_action(crate::composer::Redo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model "
        );
        window_cx.dispatch_action(crate::composer::Redo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet "
        );
        window_cx.dispatch_action(crate::composer::Redo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet @sr"
        );
        window_cx.dispatch_action(crate::composer::Redo);
        assert_eq!(
            composer.read_with(window_cx, |c, _| c.content.clone()),
            "/model sonnet @src/main.rs"
        );
    }
}
