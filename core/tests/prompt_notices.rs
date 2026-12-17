//! The toast only warns about prompts in OTHER chats; the open chat's prompts stay in
//! its cards. One test per test vector of the brief.

use hermes_core::design::{
    prompt_arrow_dot, prompt_notice_pill_words, prompt_notice_title, prompt_notice_tone,
    prompt_toast, PendingPromptItem, PendingPromptKind, PromptNoticeTone,
};
use hermes_core::{OpenChatPrompt, PromptNotice, PromptNoticeBoard};

use PendingPromptKind::{Approval, Clarify, Secret, Sudo};

fn open(chat: &str, id: &str, kind: PendingPromptKind, generation: Option<i64>) -> OpenChatPrompt {
    OpenChatPrompt {
        chat_id: chat.into(),
        chat_title: format!("{chat} chat"),
        prompt_id: id.into(),
        kind,
        execution_generation: generation,
    }
}

fn visible(chats: &[&str]) -> Vec<String> {
    chats.iter().map(|c| (*c).to_owned()).collect()
}

fn ids(notices: &[PromptNotice]) -> Vec<(&str, &str)> {
    notices.iter().map(|n| (n.chat_id.as_str(), n.prompt_id.as_str())).collect()
}

/// 1. A prompt in the visible chat: no toast entry (its inline card answers it).
#[test]
fn a_prompt_in_the_visible_chat_gets_no_notice() {
    let board = PromptNoticeBoard::new();
    let notices = board.update(vec![open("deploy", "p1", Approval, Some(1))], visible(&["deploy"]));
    assert!(notices.is_empty());
    assert_eq!(prompt_toast(notices.iter().map(|n| n.kind).collect(), false), None);
}

/// 2. A prompt in another chat: one notice with its kind, colour and words, naming the chat and the
/// prompt a tap opens.
#[test]
fn a_prompt_in_another_chat_is_a_notice_that_targets_that_chat_and_prompt() {
    let board = PromptNoticeBoard::new();
    let notices = board.update(vec![open("deploy", "p1", Approval, Some(3))], visible(&["marketing"]));
    assert_eq!(notices.len(), 1);
    let notice = &notices[0];
    assert_eq!((notice.chat_id.as_str(), notice.prompt_id.as_str()), ("deploy", "p1"));
    assert_eq!(notice.kind, Approval);
    assert_eq!(notice.execution_generation, Some(3));
    assert_eq!(notice.tone, PromptNoticeTone::Warning);
    assert_eq!(notice.title, "Approval needed · deploy chat");
    let toast = prompt_toast(vec![notice.kind], false).unwrap();
    assert_eq!(prompt_notice_pill_words(toast, notice.title.clone()), "Approval needed · deploy chat");

    let question = board.update(vec![open("marketing", "c1", Clarify, None)], visible(&[]));
    assert_eq!(question[0].title, "Hermes asked a question · marketing chat");
    // No visible chat at all (a list screen): every prompt is a notice.
    assert_eq!(ids(&question), [("marketing", "c1")]);
}

/// 3. Two prompts in two other chats: "2 waiting", newest first, no duplicates on replay or
/// reconnect.
#[test]
fn two_other_chats_stack_newest_first_without_duplicates_on_replay() {
    let board = PromptNoticeBoard::new();
    board.update(vec![open("a", "p1", Approval, Some(1))], visible(&["open"]));
    let both = board.update(
        vec![open("a", "p1", Approval, Some(1)), open("b", "c1", Clarify, None)],
        visible(&["open"]),
    );
    assert_eq!(ids(&both), [("b", "c1"), ("a", "p1")]);
    let toast = prompt_toast(both.iter().map(|n| n.kind).collect(), false).unwrap();
    assert_eq!(toast.count, 2);
    assert_eq!(prompt_notice_pill_words(toast, both[0].title.clone()), "2 waiting for you");

    // A replay lists the same prompt twice, in another order: still two, in arrival order.
    let replayed = board.update(
        vec![
            open("b", "c1", Clarify, None),
            open("a", "p1", Approval, Some(1)),
            open("b", "c1", Clarify, None),
            open("a", "p1", Approval, Some(1)),
        ],
        visible(&["open"]),
    );
    assert_eq!(ids(&replayed), [("b", "c1"), ("a", "p1")]);
    assert_eq!(replayed[1].identity, both[1].identity);
}

/// 4. A prompt that settles, is answered elsewhere or turns stale leaves the notices.
#[test]
fn a_settled_answered_or_stale_prompt_leaves_the_notices() {
    let board = PromptNoticeBoard::new();
    let two = board.update(
        vec![open("a", "p1", Approval, Some(1)), open("b", "s1", Sudo, None)],
        visible(&[]),
    );
    assert_eq!(two.len(), 2);
    let one = board.update(vec![open("b", "s1", Sudo, None)], visible(&[]));
    assert_eq!(ids(&one), [("b", "s1")]);
    assert!(board.update(vec![], visible(&[])).is_empty());
    // Raised again later, it is a new arrival: in front of an older one.
    board.update(vec![open("c", "x", Clarify, None)], visible(&[]));
    let again = board.update(vec![open("c", "x", Clarify, None), open("a", "p1", Approval, Some(1))], visible(&[]));
    assert_eq!(ids(&again), [("a", "p1"), ("c", "x")]);
}

/// 5. Opening the chat a notice points at removes the notice (its inline card shows); leaving it
/// brings the notice back in its arrival place.
#[test]
fn switching_to_the_notices_chat_removes_it() {
    let board = PromptNoticeBoard::new();
    let prompts = vec![open("a", "p1", Approval, Some(1)), open("b", "c1", Clarify, None)];
    assert_eq!(board.update(prompts.clone(), visible(&["home"])).len(), 2);
    let in_b = board.update(prompts.clone(), visible(&["b"]));
    assert_eq!(ids(&in_b), [("a", "p1")]);
    let back = board.update(prompts, visible(&["home"]));
    assert_eq!(ids(&back), [("b", "c1"), ("a", "p1")]);
}

/// 6. macOS split panes: a chat in either pane is on screen, so it gets no notice.
#[test]
fn a_chat_in_the_other_split_pane_gets_no_notice() {
    let board = PromptNoticeBoard::new();
    let notices = board.update(
        vec![open("left", "p1", Approval, Some(1)), open("right", "p2", Secret, None), open("third", "p3", Clarify, None)],
        visible(&["left", "right"]),
    );
    assert_eq!(ids(&notices), [("third", "p3")]);
}

/// 7. The open chat's own prompt scrolled out of view: the arrow's dot; in view, none.
#[test]
fn the_arrow_dot_shows_while_an_own_prompt_is_out_of_view() {
    let item = |kind, in_view| PendingPromptItem { kind, in_view };
    assert!(!prompt_arrow_dot(vec![]));
    assert!(!prompt_arrow_dot(vec![item(Approval, true)]));
    assert!(prompt_arrow_dot(vec![item(Approval, false)]));
    assert!(prompt_arrow_dot(vec![item(Clarify, true), item(Sudo, false)]));
}

/// 8. An approval replaced by a newer generation: one notice, the new one, announced as new.
#[test]
fn a_newer_approval_generation_is_one_notice_not_two() {
    let board = PromptNoticeBoard::new();
    let first = board.update(
        vec![open("a", "p1", Approval, Some(1)), open("b", "c1", Clarify, None)],
        visible(&[]),
    );
    assert_eq!(ids(&first), [("b", "c1"), ("a", "p1")]);
    // Both generations still listed (the old row not yet replaced), and the new one alone.
    for prompts in [
        vec![open("a", "p1", Approval, Some(1)), open("a", "p1", Approval, Some(2)), open("b", "c1", Clarify, None)],
        vec![open("a", "p1", Approval, Some(2)), open("b", "c1", Clarify, None)],
    ] {
        let next = board.update(prompts, visible(&[]));
        assert_eq!(ids(&next), [("a", "p1"), ("b", "c1")], "the newer generation is the newest arrival");
        assert_eq!(next[0].execution_generation, Some(2));
        assert_ne!(next[0].identity, first[1].identity);
    }
    // An unnumbered replay of a numbered approval does not replace it.
    let kept = board.update(
        vec![open("a", "p1", Approval, None), open("a", "p1", Approval, Some(2))],
        visible(&[]),
    );
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].execution_generation, Some(2));
}

/// 9. Colours: sudo / secret DANGER, approval WARNING, a question neutral.
#[test]
fn each_kind_has_its_tone() {
    assert_eq!(prompt_notice_tone(Sudo), PromptNoticeTone::Danger);
    assert_eq!(prompt_notice_tone(Secret), PromptNoticeTone::Danger);
    assert_eq!(prompt_notice_tone(Approval), PromptNoticeTone::Warning);
    assert_eq!(prompt_notice_tone(Clarify), PromptNoticeTone::Neutral);
    let board = PromptNoticeBoard::new();
    let tones: Vec<_> = board
        .update(
            vec![open("a", "1", Approval, None), open("b", "2", Clarify, None), open("c", "3", Sudo, None), open("d", "4", Secret, None)],
            visible(&[]),
        )
        .into_iter()
        .map(|n| (n.kind, n.tone))
        .collect();
    assert_eq!(
        tones,
        [
            (Secret, PromptNoticeTone::Danger),
            (Sudo, PromptNoticeTone::Danger),
            (Clarify, PromptNoticeTone::Neutral),
            (Approval, PromptNoticeTone::Warning),
        ]
    );
}

#[test]
fn a_notice_without_a_chat_title_names_only_what_waits() {
    assert_eq!(prompt_notice_title(Secret, "  ".into()), "Credential requested");
    assert_eq!(prompt_notice_title(Sudo, "Ops".into()), "Password requested · Ops");
}
