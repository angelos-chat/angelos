use crate::{chat_view, markdown, select::At};
use std::collections::HashMap;

use gpui::{AnyElement, App, Entity, FontWeight, Subscription, Window, div, prelude::*, px};
use hermes_core::design::clarify_quick_pick;
use hermes_core::models::{ClarifyPrompt, ClarifyQuestion};

use crate::composer::Composer;

#[derive(Clone, Copy)]
pub enum Action {
    Pick { question: usize, choice: usize },
    /// "Other…": the question takes words of the owner's own instead of a choice.
    Other(usize),
    Save(usize),
    Submit,
    Skip,
}

pub enum Answer {
    Lock { question: String, answer: String },
    Submit(Option<HashMap<String, String>>),
}

pub struct Clarify {
    pub id: String,
    batch: bool,
    questions: Vec<Question>,
    resolution: Option<&'static str>,
    error: Option<String>,
    pub input_observers: Vec<Subscription>,
}

struct Question {
    question: ClarifyQuestion,
    /// The field: for a question without choices, and behind "Other…" for one with them.
    input: Option<Entity<Composer>>,
    /// "Other…" is chosen: the field answers instead of the choices.
    other: bool,
    selected: Option<Vec<bool>>,
    saved: Option<String>,
}

impl Question {
    fn new(question: ClarifyQuestion, saved: Option<String>, cx: &mut App) -> Self {
        // A saved answer that is none of the choices was written in the field.
        let other = !question.choices.is_empty()
            && saved.as_ref().is_some_and(|answer| {
                !question.choices.contains(answer)
                    && !(question.multi_select
                        && answer.split(", ").all(|part| question.choices.iter().any(|c| c == part)))
            });
        let input = cx.new(|cx| {
            let mut input = Composer::new(cx);
            input.set_placeholder("Your answer");
            input.submit_enabled = false;
            if let Some(text) = saved.as_ref().filter(|_| question.choices.is_empty() || other) {
                input.restore_draft(text.clone(), cx);
            }
            input
        });
        Self {
            question,
            input: Some(input),
            other,
            selected: None,
            saved,
        }
    }

    /// Whether the field answers this question.
    fn typed(&self) -> bool {
        self.question.choices.is_empty() || self.other
    }

    fn answer(&self, cx: &App) -> Option<String> {
        let answer = if let Some(input) = self.input.as_ref().filter(|_| self.typed()) {
            input.read(cx).content.trim().to_owned()
        } else if let Some(selected) = &self.selected {
            self.question
                .choices
                .iter()
                .zip(selected)
                .filter_map(|(choice, &selected)| selected.then_some(choice.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            self.saved.clone().unwrap_or_default()
        };
        (!answer.is_empty()).then_some(answer)
    }

    fn is_selected(&self, choice: usize) -> bool {
        if self.other {
            return false;
        }
        if let Some(selected) = &self.selected {
            return selected[choice];
        }
        self.saved.as_ref().is_some_and(|answer| {
            let choice = &self.question.choices[choice];
            answer == choice
                || (self.question.multi_select
                    && !self.question.choices.contains(answer)
                    && answer.split(", ").any(|value| value == choice))
        })
    }

    fn pick(&mut self, choice: usize) -> bool {
        if choice >= self.question.choices.len() {
            return false;
        }
        self.other = false;
        self.selected = Some(if self.question.multi_select {
            (0..self.question.choices.len())
                .map(|index| self.is_selected(index) ^ (index == choice))
                .collect()
        } else {
            (0..self.question.choices.len())
                .map(|index| index == choice)
                .collect()
        });
        true
    }

    fn merge_saved(&mut self, answer: String, cx: &mut App) {
        if let Some(input) = self.input.as_ref().filter(|_| self.typed())
            && input.read(cx).content.trim() == self.saved.as_deref().unwrap_or_default()
        {
            input.update(cx, |input, cx| input.restore_draft(answer.clone(), cx));
        }
        self.saved = Some(answer);
    }

    fn lock_answer(&self, cx: &App) -> Option<Answer> {
        let answer = self.answer(cx)?;
        (self.saved.as_ref() != Some(&answer)).then(|| Answer::Lock {
            question: self.question.qid.clone(),
            answer,
        })
    }
}

impl Clarify {
    pub fn new(prompt: ClarifyPrompt, cx: &mut App) -> Self {
        let mut saved = prompt.answers;
        let questions = prompt
            .questions
            .into_iter()
            .map(|question| {
                let answer = saved.remove(&question.qid);
                Question::new(question, answer, cx)
            })
            .collect();
        Self {
            id: prompt.request_id,
            batch: prompt.batch,
            questions,
            resolution: None,
            error: None,
            input_observers: Vec::new(),
        }
    }

    pub fn inputs(&self) -> impl Iterator<Item = &Entity<Composer>> {
        self.questions
            .iter()
            .filter_map(|question| question.input.as_ref())
    }

    pub fn merge_replay(&mut self, mut answers: HashMap<String, String>, cx: &mut App) {
        if self.resolution.is_none() {
            for question in &mut self.questions {
                if let Some(answer) = answers.remove(&question.question.qid) {
                    question.merge_saved(answer, cx);
                }
            }
        }
    }

    /// A tap on a choice answers at once (R11): one question, single choice, with choices,
    /// nothing saved yet.
    fn quick_pick(&self) -> bool {
        let questions = self.questions.iter().map(|q| q.question.clone()).collect();
        let locked = self.questions.iter().any(|q| q.saved.is_some());
        clarify_quick_pick(questions, locked)
    }

    fn can_save_progress(&self, index: usize) -> bool {
        // The gateway resolves the request when the last answer is locked. Leave that
        // answer for Submit so saving progress doesn't end the prompt.
        self.batch
            && self
                .questions
                .iter()
                .enumerate()
                .any(|(other, question)| other != index && question.saved.is_none())
    }

    fn all_answers(&self, cx: &App) -> Option<HashMap<String, String>> {
        if self.questions.is_empty() {
            return None;
        }
        self.questions
            .iter()
            .map(|question| Some((question.question.qid.clone(), question.answer(cx)?)))
            .collect()
    }

    pub fn act(&mut self, action: Action, cx: &App) -> Option<Answer> {
        if self.resolution.is_some() {
            return None;
        }
        self.error = None;
        match action {
            Action::Pick { question, choice } => {
                let quick_pick = self.quick_pick();
                let can_save = self.can_save_progress(question);
                let question = self.questions.get_mut(question)?;
                if !question.pick(choice) {
                    return None;
                }
                if quick_pick {
                    return self
                        .all_answers(cx)
                        .map(|answers| Answer::Submit(Some(answers)));
                }
                if can_save && !question.question.multi_select {
                    question.lock_answer(cx)
                } else {
                    None
                }
            }
            Action::Other(index) => {
                let question = self.questions.get_mut(index)?;
                if !question.question.choices.is_empty() {
                    question.other = !question.other;
                    question.selected = None;
                }
                None
            }
            Action::Save(index) if self.can_save_progress(index) => {
                self.questions.get(index)?.lock_answer(cx)
            }
            Action::Save(_) => None,
            Action::Submit => self
                .all_answers(cx)
                .map(|answers| Answer::Submit(Some(answers))),
            Action::Skip => Some(Answer::Submit(None)),
        }
    }

    /// Still waiting for an answer.
    pub fn is_open(&self) -> bool {
        self.resolution.is_none()
    }

    /// Answered somewhere else (another app, the gateway timing out).
    pub fn settle(&mut self) {
        self.resolution.get_or_insert("Answered elsewhere");
        self.error = None;
    }

    pub fn answered(&mut self, answer: Answer, result: Result<(), String>) {
        match (answer, result) {
            (Answer::Lock { question, answer }, Ok(())) if self.resolution.is_none() => {
                if let Some(question) = self
                    .questions
                    .iter_mut()
                    .find(|item| item.question.qid == question)
                {
                    question.saved = Some(answer);
                }
                self.error = None;
            }
            (Answer::Submit(answers), Ok(())) => {
                if let Some(answers) = answers {
                    for question in &mut self.questions {
                        question.saved = answers.get(&question.question.qid).cloned();
                    }
                    self.resolution = Some("Answered");
                } else {
                    self.resolution = Some("Skipped");
                }
                self.error = None;
            }
            (_, Err(error)) if self.resolution.is_none() => self.error = Some(error),
            _ => {}
        }
    }

    /// The card while it waits (README §2 Clarify): SURFACE r15 with an ACCENT_LINE hairline;
    /// "?" and "Hermes needs more information" with how many questions; each question in reading
    /// size, its choices as buttons ending with "Other…", or its field; a saved answer with a
    /// lock. Skip and Submit; a quick pick answers with a tap. Answered: one quiet line.
    pub fn render(
        &self,
        at: At,
        enabled: bool,
        sending: bool,
        cx: &App,
        on_action: impl Fn(Action, &mut Window, &mut App) + Clone + 'static,
    ) -> AnyElement {
        use crate::theme;
        if let Some(resolution) = self.resolution {
            let answers: Vec<String> = self
                .questions
                .iter()
                .filter_map(|question| question.saved.clone())
                .collect();
            return match resolution {
                "Answered" if !answers.is_empty() => crate::approval::settled_row(
                    "check",
                    div()
                        .flex()
                        .min_w_0()
                        .child("Answered:\u{a0}")
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(answers.join(" · ")),
                        ),
                    None,
                ),
                "Skipped" => crate::approval::settled_row("x", resolution, None),
                _ => crate::approval::settled_row("check", resolution, None),
            };
        }
        let quick_pick = self.quick_pick();
        let questions = self.questions.iter().enumerate().map(|(index, question)| {
            let mut section = div()
                .id(("clarify-question", index))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(14.5))
                        .line_height(px(23.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(markdown::prose(
                            &question.question.question,
                            At {
                                scope: at.scope.clone(),
                                block: (at.block.0, index),
                            },
                        )),
                );
            let answer = question.answer(cx);
            // A batch's answer already saved: a lock and the answer, quiet.
            let locked = question
                .saved
                .as_ref()
                .filter(|saved| Some(*saved) == answer.as_ref() && self.batch);
            if !question.question.choices.is_empty() {
                let multi = question.question.multi_select;
                let choices = question.question.choices.iter().enumerate().map(|(choice, label)| {
                    let on_action = on_action.clone();
                    choice_button(
                        ("clarify-choice", index * 100 + choice),
                        label.clone(),
                        question.is_selected(choice),
                        multi,
                        enabled,
                    )
                    .when(enabled, |button| {
                        button.on_click(move |_, window, cx| {
                            on_action(Action::Pick { question: index, choice }, window, cx)
                        })
                    })
                });
                let other = {
                    let on_action = on_action.clone();
                    choice_button(
                        ("clarify-other", index),
                        "Other…".into(),
                        question.other,
                        false,
                        enabled,
                    )
                    .when(enabled, |button| {
                        button.on_click(move |_, window, cx| on_action(Action::Other(index), window, cx))
                    })
                };
                section = section.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .children(choices)
                        .child(other),
                );
            }
            if question.typed()
                && let Some(input) = &question.input
            {
                section = section.child(
                    div()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::window())
                        .px(px(12.))
                        .py(px(8.))
                        .text_size(px(13.))
                        .child(input.clone()),
                );
            }
            section
                .children(locked.map(|saved| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(theme::muted())
                        .child(theme::icon("lock-keyhole", 12., theme::muted()))
                        .child(div().min_w_0().truncate().child(saved.clone()))
                }))
                .when(
                    self.can_save_progress(index) && (question.typed() || question.question.multi_select),
                    |section| {
                        let can_save = enabled
                            && answer.is_some()
                            && answer.as_ref() != question.saved.as_ref();
                        let on_action = on_action.clone();
                        section.child(div().flex().child(
                            ghost("save", "Save answer", can_save).when(can_save, |button| {
                                button.on_click(move |_, window, cx| {
                                    on_action(Action::Save(index), window, cx)
                                })
                            }),
                        ))
                    },
                )
        });
        let can_submit = enabled && self.all_answers(cx).is_some();
        let any_other = self.questions.iter().any(|question| question.other);
        let on_skip = on_action.clone();
        div()
            .w_full()
            .rounded(px(15.))
            .border_1()
            .border_color(theme::accent_line())
            .bg(theme::surface())
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_size(px(13.))
            .line_height(px(19.5))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().mt(px(1.)).child(theme::icon("circle-help", 18., theme::text())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Hermes needs more information"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(theme::muted())
                                    .child(chat_view::clarify_subtitle(self.questions.len(), quick_pick)),
                            ),
                    ),
            )
            .children(questions)
            .children(
                self.error
                    .clone()
                    .map(|error| {
                        div()
                            .text_size(px(12.))
                            .text_color(theme::danger())
                            .child(format!("Your answer was not sent. {error}"))
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .when(sending, |row| row.child(theme::busy_ring(14.)))
                    .child(ghost("skip", "Skip", enabled).when(enabled, |button| {
                        button.on_click(move |_, window, cx| on_skip(Action::Skip, window, cx))
                    }))
                    .when(!quick_pick || any_other, |actions| {
                        let on_action = on_action.clone();
                        actions.child(primary("submit", "Submit", can_submit).when(
                            can_submit,
                            |button| {
                                button.on_click(move |_, window, cx| {
                                    on_action(Action::Submit, window, cx)
                                })
                            },
                        ))
                    }),
            )
            .into_any_element()
    }
}

/// A choice: r12, SURFACE with BORDER; chosen, SURFACE_ALT inside a 1.5 TEXT ring. A choice of
/// several carries a checkbox.
fn choice_button(
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    checkbox: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    use crate::theme;
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_selected(selected)
        .max_w_full()
        .min_h(px(32.))
        .px(px(14.))
        .py(px(6.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(12.))
        .map(|button| {
            if selected {
                button
                    .border(px(1.5))
                    .border_color(theme::text())
                    .bg(theme::surface_alt())
            } else {
                button
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::surface())
            }
        })
        .text_size(px(13.))
        .line_height(px(17.5))
        .when(checkbox, |button| {
            button.child(theme::icon(
                if selected { "square-check" } else { "square" },
                15.,
                if selected { theme::text() } else { theme::muted() },
            ))
        })
        .child(label)
        .when(enabled, |button| {
            button
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|button| button.bg(theme::hover()))
        })
        .when(!enabled, |button| button.text_color(theme::muted()))
}

/// A quiet button: MUTED words, no fill (Skip, Save answer).
pub(crate) fn ghost(id: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    use crate::theme;
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(px(32.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded_full()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if enabled { theme::muted() } else { theme::faint() })
        .child(label)
        .when(enabled, |button| {
            button
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|button| button.bg(theme::hover()).text_color(theme::text()))
        })
}

/// The filled answer (Submit, Enter password…): ACCENT, 32 high.
pub fn primary(id: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    use crate::theme;
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .h(px(32.))
        .px(px(16.))
        .flex()
        .items_center()
        .rounded_full()
        .font_weight(FontWeight::MEDIUM)
        .bg(theme::accent())
        .text_color(theme::on_accent())
        .child(label)
        .when(enabled, |button| {
            button
                .focusable()
                .tab_stop(true)
                .focus_visible(|style| style.border_2().border_color(theme::accent()))
                .cursor_pointer()
                .hover(|button| button.opacity(0.88))
                .active(|button| button.opacity(0.7))
        })
        .when(!enabled, |button| button.opacity(0.45))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_keeps_the_last_answer_for_submit() {
        let question = |id: &str| Question {
            question: ClarifyQuestion {
                qid: id.into(),
                question: id.into(),
                choices: vec!["Yes".into(), "No".into()],
                multi_select: false,
            },
            input: None,
            other: false,
            selected: None,
            saved: None,
        };
        let mut prompt = Clarify {
            id: "request".into(),
            batch: true,
            questions: vec![question("a"), question("b")],
            resolution: None,
            error: None,
            input_observers: Vec::new(),
        };
        assert!(prompt.can_save_progress(0));
        assert!(prompt.can_save_progress(1));
        prompt.answered(
            Answer::Lock {
                question: "a".into(),
                answer: "Yes".into(),
            },
            Ok(()),
        );
        assert!(prompt.can_save_progress(0));
        assert!(!prompt.can_save_progress(1));
        assert!(prompt.questions[0].is_selected(0));
        // With an answer saved, a tap no longer answers at once (R11).
        assert!(!prompt.quick_pick());
    }

    #[gpui::test]
    fn one_question_is_a_quick_pick_until_other_takes_words(cx: &mut gpui::TestAppContext) {
        let mut prompt = cx.update(|cx| {
            Clarify::new(
                ClarifyPrompt {
                    request_id: "request".into(),
                    batch: false,
                    questions: vec![ClarifyQuestion {
                        qid: "band".into(),
                        question: "Pin the 2.4 GHz radio too?".into(),
                        choices: vec!["Channel 1".into(), "Channel 6".into()],
                        multi_select: false,
                    }],
                    answers: HashMap::new(),
                    replayed: false,
                },
                cx,
            )
        });
        assert!(prompt.quick_pick());
        cx.update(|cx| {
            // "Other…" opens the field; nothing is sent until Submit.
            assert!(prompt.act(Action::Other(0), cx).is_none());
            assert!(prompt.questions[0].typed());
            assert!(prompt.all_answers(cx).is_none());
        });
        let input = prompt.questions[0].input.clone().unwrap();
        cx.update(|cx| input.update(cx, |input, cx| input.restore_draft("Channel 11".into(), cx)));
        cx.update(|cx| {
            let Some(Answer::Submit(Some(answers))) = prompt.act(Action::Submit, cx) else {
                panic!("Submit sends the typed answer");
            };
            assert_eq!(answers["band"], "Channel 11");
            // A tap on a choice takes over again, and answers at once.
            let Some(Answer::Submit(Some(answers))) =
                prompt.act(Action::Pick { question: 0, choice: 1 }, cx)
            else {
                panic!("a quick pick answers with a tap");
            };
            assert_eq!(answers["band"], "Channel 6");
        });
    }
}
