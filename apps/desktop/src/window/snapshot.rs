//! Developer only: saves pictures of the window to `HERMES_DESKTOP_SNAPSHOT`, light and dark,
//! so the look can be checked without watching the screen. Point it at a fake gateway.

use std::{
    path::PathBuf,
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};

use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowHandle, point, px,
};

use super::{Desktop, Tab};
use crate::gateway::{Request, Update};
use hermes_core::models::{SessionEvent, TodoItem};

static THEME: AtomicU8 = AtomicU8::new(0);

pub fn forced_dark() -> Option<bool> {
    match THEME.load(Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

async fn pause(cx: &mut AsyncApp, milliseconds: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(milliseconds))
        .await;
}

async fn shot(cx: &mut AsyncApp, window: WindowHandle<Desktop>, directory: &PathBuf, name: &str) {
    for (theme, suffix) in [(1, "light"), (2, "dark")] {
        THEME.store(theme, Ordering::Relaxed);
        let _ = window.update(cx, |_, window, cx| {
            window.refresh();
            cx.notify();
        });
        // Two refreshes: the first frame after a change can still be the old one.
        pause(cx, 500).await;
        let _ = window.update(cx, |_, window, cx| {
            window.refresh();
            cx.notify();
        });
        pause(cx, 700).await;
        let any: AnyWindowHandle = window.into();
        // Draw here: macOS stops asking a covered window for frames.
        let picture = cx.update_window(any, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.render_to_image()
        });
        match picture {
            Ok(Ok(image)) => {
                let path = directory.join(format!("{name}-{suffix}.png"));
                if let Err(error) = image.save(&path) {
                    eprintln!("{}: {error}", path.display());
                }
            }
            Ok(Err(error)) => eprintln!("render: {error}"),
            Err(error) => eprintln!("window: {error}"),
        }
    }
}

/// Pictures of the window in quick turns, light only, to see motion frame by frame:
/// `{name}-00.png`, `{name}-01.png`…
async fn burst(
    cx: &mut AsyncApp,
    window: WindowHandle<Desktop>,
    directory: &std::path::Path,
    name: &str,
    frames: usize,
) {
    THEME.store(1, Ordering::Relaxed);
    let any: AnyWindowHandle = window.into();
    for frame in 0..frames {
        let picture = cx.update_window(any, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.render_to_image()
        });
        if let Ok(Ok(image)) = picture {
            let _ = image.save(directory.join(format!("{name}-{frame:02}.png")));
        }
        pause(cx, 30).await;
    }
}

pub fn start(cx: &mut App) {
    let Some(directory) = std::env::var_os("HERMES_DESKTOP_SNAPSHOT").map(PathBuf::from) else {
        return;
    };
    let Some(window) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Desktop>())
    else {
        return;
    };
    cx.spawn(async move |cx| {
        pause(cx, 3000).await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.open(Request::New(None), cx);
        });
        pause(cx, 1500).await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.submit("Can you check the deploy script?".into(), cx);
        });
        burst(cx, window, &directory, "motion-send", 24).await;
        pause(cx, 1500).await;
        shot(cx, window, &directory, "chat").await;
        // Right press on a word of the reply, then on a chat in the sidebar.
        for (name, at) in [
            ("menu-text", point(px(420.), px(645.))),
            ("menu-row", point(px(60.), px(176.))),
        ] {
            let any: AnyWindowHandle = window.into();
            let _ = cx.update_window(any, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: at,
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Right,
                        position: at,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
            });
            burst(cx, window, &directory, &format!("motion-{name}"), 5).await;
            pause(cx, 400).await;
            shot(cx, window, &directory, name).await;
            let _ = cx.update_window(any, |_, window, cx| {
                eprintln!("{name}: closed {}", crate::theme::close_menu(window, cx));
                crate::select::clear(cx);
            });
        }
        // What the fake gateway cannot send, given to the window as the worker would.
        let _ = window.update(cx, |desktop, _, cx| {
            let key = desktop.chat.key();
            let todo = |content: &str, status: &str| TodoItem {
                id: content.into(),
                content: content.into(),
                status: status.into(),
            };
            for event in [
                SessionEvent::MessageStart { turn_id: None },
                SessionEvent::Reasoning {
                    channel: "reasoning".into(),
                    text: "The script lives in `scripts/`.\nChecking the **flags** first:\n\n- `--dry-run`\n- `--force`".into(),
                },
                SessionEvent::MessageDelta {
                    text: "| Flag | Meaning |\n|---|---|\n| `--dry-run` | **Nothing** is changed |\n| `--force` | Skips checks |"
                        .into(),
                },
                SessionEvent::Status {
                    kind: "tool".into(),
                    text: "Reading deploy.sh…".into(),
                },
                SessionEvent::TodoUpdated {
                    todos: vec![
                        todo("Read the script", "completed"),
                        todo("Check the flags", "in_progress"),
                        todo("Report back", "pending"),
                    ],
                },
            ] {
                desktop.receive(
                    Update::Event(key.0.clone(), key.1.clone(), event),
                    None,
                    cx,
                );
            }
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "turn").await;
        // A wide window: the chat stays in the middle.
        for (name, width) in [("wide", 1700.), ("", 1080.)] {
            let _ = window.update(cx, |_, window, _| {
                window.resize(gpui::size(px(width), px(760.)));
            });
            pause(cx, 700).await;
            if !name.is_empty() {
                shot(cx, window, &directory, name).await;
            }
        }
        let thoughts = |desktop: &mut Desktop, cx: &mut gpui::Context<Desktop>| {
            for index in 0..desktop.chat.transcript.list.item_count() {
                desktop.chat.transcript.toggle_thought(index);
            }
            cx.notify();
        };
        let _ = window.update(cx, |desktop, _, cx| thoughts(desktop, cx));
        pause(cx, 500).await;
        shot(cx, window, &directory, "thought").await;
        // A tool under way, and a request of a chat that is not looked at.
        let _ = window.update(cx, |desktop, window, cx| {
            let key = desktop.chat.key();
            let started = SessionEvent::ToolStart {
                tool_id: "t1".into(),
                name: "terminal".into(),
                context: None,
                arguments: r#"{"command":"cargo test"}"#.into(),
                preview: None,
            };
            desktop.receive(Update::Event(key.0, key.1, started), Some(window), cx);
            cx.notify();
        });
        pause(cx, 300).await;
        shot(cx, window, &directory, "running").await;
        let _ = window.update(cx, |desktop, _, cx| thoughts(desktop, cx));
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.opening = Some(super::tabs::Opening {
                started: std::time::Instant::now(),
                revealed: true,
                key: desktop.chat.key(),
                title: "Fix the build".into(),
                preview: None,
                reopen: None,
                failed: None,
                in_place: false,
            });
            desktop.busy = true;
            cx.notify();
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "loading").await;
        // The same, with messages kept from last time.
        let _ = window.update(cx, |desktop, _, cx| {
            let key = desktop.chat.key();
            let said = |role: &str, text: &str| {
                serde_json::from_value(serde_json::json!({ "role": role, "text": text }))
                    .expect("a message")
            };
            desktop.store.save_messages(
                &key.0,
                "kept",
                &[
                    said("user", "Is the build green?"),
                    said("assistant", "Yes, **all** jobs passed."),
                ],
            );
            let preview = desktop.preview(&key.0, "kept");
            if let Some(opening) = &mut desktop.opening {
                opening.preview = preview;
            }
            cx.notify();
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "kept").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.opening = None;
            desktop.busy = false;
            cx.notify();
        });
        // Drag from the question into the reply, then copy, as a hand would.
        let down = point(px(927.), px(262.));
        let up = point(px(470.), px(340.));
        let any: AnyWindowHandle = window.into();
        let _ = cx.update_window(any, |_, window, cx| {
            let mouse = |position| MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            };
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    pressed_button: None,
                    ..mouse(down)
                }),
                cx,
            );
            window.draw(cx).clear(cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: down,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.draw(cx).clear(cx);
            window.dispatch_event(PlatformInput::MouseMove(mouse(up)), cx);
            window.draw(cx).clear(cx);
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: up,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        });
        pause(cx, 400).await;
        // Only the app's own selection is reported: the clipboard is the owner's, not ours.
        let _ = cx.update_window(any, |_, _, cx| {
            eprintln!("selected: {:?}", crate::select::selected_text(cx));
        });
        shot(cx, window, &directory, "selected").await;
        let _ = window.update(cx, |desktop, _, cx| {
            crate::select::clear(cx);
            desktop.more_open = true;
        });
        burst(cx, window, &directory, "motion-more", 5).await;
        pause(cx, 400).await;
        shot(cx, window, &directory, "more").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.more_open = false;
            desktop.model_open = true;
            desktop.compose(crate::composing::ComposeWork::Models, cx);
        });
        pause(cx, 800).await;
        shot(cx, window, &directory, "model").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop
                .model_search
                .update(cx, |input, cx| input.restore_draft("bi".into(), cx));
        });
        pause(cx, 400).await;
        shot(cx, window, &directory, "model-search").await;
        let _ = window.update(cx, |desktop, _, _| {
            desktop.model_open = false;
            desktop.effort_open = true;
        });
        pause(cx, 400).await;
        shot(cx, window, &directory, "effort").await;
        let _ = window.update(cx, |desktop, _, _| desktop.effort_open = false);
        for (name, text) in [("complete", "/"), ("mention", "ask @")] {
            let _ = window.update(cx, |desktop, _, cx| {
                desktop
                    .composer
                    .update(cx, |input, cx| input.restore_draft(text.into(), cx));
            });
            pause(cx, 800).await;
            shot(cx, window, &directory, name).await;
        }
        let _ = window.update(cx, |desktop, _, cx| {
            desktop
                .composer
                .update(cx, |input, cx| input.restore_draft(String::new(), cx));
            let key = desktop.chat.key();
            for event in [
                SessionEvent::MessageStart { turn_id: None },
                SessionEvent::MessageDelta {
                    text: "```diff\n@@ -1,2 +1,2 @@\n-set -e\n+set -eu\n echo done\n```\n\n```rust\n// Count the flags\nfn count() -> usize { let name = \"deploy\"; 42 }\n```"
                        .into(),
                },
                SessionEvent::MessageComplete {
                    text: None,
                    status: None,
                    reasoning: None,
                    error: None,
                    error_surface: None, recoverable: None, failure_reason: None,
                },
            ] {
                desktop.receive(Update::Event(key.0.clone(), key.1.clone(), event), None, cx);
            }
        });
        pause(cx, 800).await;
        shot(cx, window, &directory, "code").await;
        // An approval with every answer offered.
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.chat.transcript.add_approval(hermes_core::models::ApprovalPrompt {
                prompt_id: "snapshot-approval".into(),
                execution_generation: Some(1),
                command: "python3 - <<'PY'\nprint('TOTAL', round(42.5, 2))\nPY".into(),
                description: "Run a short script to sum the totals.".into(),
                choices: ["once", "session", "always", "deny"].map(String::from).to_vec(),
                replayed: false,
            });
            desktop.sync_chat_waiting();
            desktop.chat.transcript.list.scroll_to_end();
            cx.notify();
        });
        pause(cx, 800).await;
        shot(cx, window, &directory, "approval").await;
        // A long chat read from the top: the arrow back to the newest message shows.
        let _ = window.update(cx, |desktop, _, cx| {
            for turn in 0..30 {
                desktop
                    .chat
                    .transcript
                    .push_user(format!("Question {turn}: what changed?"), &[]);
                desktop
                    .chat
                    .transcript
                    .push_notice(
                        format!("Answer {turn}: nothing much."),
                        hermes_core::design::NoticeLevel::Info,
                    );
            }
            desktop.chat.transcript.list.scroll_to_end();
            cx.notify();
        });
        pause(cx, 800).await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.chat.transcript.list.scroll_by(px(-2400.));
            cx.notify();
        });
        pause(cx, 800).await;
        shot(cx, window, &directory, "scrolled-up").await;
        // Pictures and a video, with a status line under them. The fake gateway serves no
        // files, so the reply's copies are put where a fetch would have left them.
        if let Some(fixtures) = std::env::var_os("HERMES_DESKTOP_SNAPSHOT_MEDIA").map(PathBuf::from)
        {
            let gateway_id = window
                .update(cx, |desktop, _, _| desktop.chat.gateway.clone())
                .unwrap_or_default();
            for name in ["plot.png", "clip.mp4"] {
                let copy =
                    crate::media::destination(&gateway_id, &format!("/home/hermes/out/{name}"));
                let _ = crate::media_store::ensure_private_dir(copy.parent().expect("a folder"));
                let _ = std::fs::copy(fixtures.join(name), copy);
            }
            let _ = window.update(cx, |desktop, _, cx| {
                desktop
                    .chat
                    .transcript
                    .push_user("Here is my owl.".into(), &[fixtures.join("owl.heic")]);
                let key = desktop.chat.key();
                for event in [
                    SessionEvent::MessageStart { turn_id: None },
                    SessionEvent::MessageDelta {
                        text: "Here is the chart and a clip of the run.\n\nMEDIA:/home/hermes/out/plot.png\n\nMEDIA:/home/hermes/out/clip.mp4".into(),
                    },
                    SessionEvent::MessageComplete {
                        text: None,
                        status: None,
                        reasoning: None,
                        error: None,
                        error_surface: None, recoverable: None, failure_reason: None,
                    },
                ] {
                    desktop.receive(
                        Update::Event(key.0.clone(), key.1.clone(), event),
                        None,
                        cx,
                    );
                }
                desktop.notice = "File saved.".into();
                cx.notify();
            });
            // Drawn once, so the rows ask for their media before the first picture.
            let any: AnyWindowHandle = window.into();
            let _ = cx.update_window(any, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            pause(cx, 4000).await;
            for (name, width) in [("media", 1080.), ("media-wide", 1700.), ("media-narrow", 820.)] {
                let _ = window.update(cx, |desktop, window, cx| {
                    window.resize(gpui::size(px(width), px(760.)));
                    desktop.chat.transcript.list.scroll_to_end();
                    cx.notify();
                });
                pause(cx, 800).await;
                shot(cx, window, &directory, name).await;
            }
            // The picture in the viewer, then the video in the player window.
            let file = |name: &str, kind| {
                crate::transcript::TranscriptFile::remote(hermes_core::MessageFile {
                    path: format!("/home/hermes/out/{name}"),
                    name: name.into(),
                    kind,
                })
            };
            let _ = window.update(cx, |desktop, window, cx| {
                window.resize(gpui::size(px(1080.), px(760.)));
                desktop.show_media(&file("plot.png", hermes_core::MessageFileKind::Image), cx);
            });
            pause(cx, 1500).await;
            shot(cx, window, &directory, "viewer").await;
            let _ = window.update(cx, |desktop, _, cx| {
                let viewport = desktop.viewport;
                if let Some(viewer) = &mut desktop.viewer {
                    viewer.zoom_by(3., viewport);
                }
                cx.notify();
            });
            pause(cx, 600).await;
            shot(cx, window, &directory, "viewer-zoomed").await;
            let _ = window.update(cx, |desktop, _, cx| {
                desktop.viewer = None;
                desktop.show_media(&file("clip.mp4", hermes_core::MessageFileKind::Video), cx);
            });
            pause(cx, 2500).await;
            if let Some(number) = crate::player::window_number() {
                let path = directory.join("player.png");
                let status = std::process::Command::new("/usr/sbin/screencapture")
                    .args(["-x", "-o", "-l", &number.to_string()])
                    .arg(&path)
                    .status();
                eprintln!("player window {number}: {status:?}, item and rate {:?}", crate::player::status());
            } else {
                eprintln!("player window: none");
            }
            crate::player::close();
            let _ = window.update(cx, |desktop, window, _| {
                window.resize(gpui::size(px(1080.), px(760.)));
                desktop.notice.clear();
            });
        }
        // Telegram chats of each shape, made from a listed row.
        let _ = window.update(cx, |desktop, _, cx| {
            let Some(group) = desktop.profiles.first_mut() else {
                return;
            };
            let Some(base) = group.sessions.first().cloned() else {
                return;
            };
            let shapes = [
                ("Weekend plans", "100", "dm", None),
                ("Groceries", "100", "dm", None),
                ("Release night", "-200", "group", None),
                ("Fix the build", "-300", "group", Some("7")),
                ("Flaky test", "-300", "group", Some("7")),
                ("New logo", "-300", "group", Some("9")),
            ];
            for (index, (title, chat, kind, thread)) in shapes.into_iter().enumerate() {
                let mut row = base.clone();
                row.session_id = format!("telegram-{index}");
                row.title = Some(title.into());
                row.source = Some("telegram".into());
                row.chat_id = Some(chat.into());
                row.chat_type = Some(kind.into());
                row.thread_id = thread.map(str::to_owned);
                row.pinned = false;
                // The older of the two direct-message chats: Telegram moved on from it.
                row.ended = index == 1;
                group.messaging.push(row);
            }
            // The shown chat as one Telegram closed, for the header's mark.
            if let Some((shown, _)) = desktop.session.clone() {
                let mut row = base.clone();
                row.session_id = shown;
                row.title = Some("Old plans".into());
                row.source = Some("telegram".into());
                row.chat_id = Some("100".into());
                row.chat_type = Some("dm".into());
                row.ended = true;
                if let Some(group) = desktop.profiles.first_mut() {
                    group.messaging.push(row);
                }
            }
            desktop.tab = Tab::Messaging;
            desktop.gateway_menu = true;
            cx.notify();
        });
        pause(cx, 800).await;
        shot(cx, window, &directory, "switcher").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.gateway_menu = false;
            cx.notify();
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "telegram").await;
        // Name a topic: the editor, then what the gateway saved.
        let _ = window.update(cx, |desktop, window, cx| {
            let target = super::sidebar::TopicTarget {
                profile: "default".into(),
                chat_id: "-300".into(),
                thread_id: "7".into(),
                name: String::new(),
            };
            desktop.start_topic_rename(target, window, cx);
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "topic-editor").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.finish_topic_rename("Releases".into(), cx)
        });
        pause(cx, 1500).await;
        let _ = window.update(cx, |desktop, _, _| eprintln!("topic: {}", desktop.notice));
        shot(cx, window, &directory, "topic-named").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.gateway_menu = false;
            desktop.tab = Tab::Chats;
            cx.notify();
        });
        pause(cx, 500).await;
        shot(cx, window, &directory, "chats").await;
        let _ = window.update(cx, |desktop, window, cx| desktop.show_palette(window, cx));
        burst(cx, window, &directory, "motion-palette", 8).await;
        pause(cx, 800).await;
        shot(cx, window, &directory, "palette").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.palette_open = false;
            cx.notify();
        });
        let _ = window.update(cx, |desktop, _, cx| {
            if let Some(row) = desktop
                .profiles
                .first()
                .and_then(|group| group.sessions.first())
                .map(|row| (row.session_id.clone(), row.profile.clone()))
            {
                desktop.open_chat(row.0, row.1, cx);
            }
        });
        pause(cx, 1500).await;
        let _ = window.update(cx, |desktop, _, cx| desktop.toggle_split(cx));
        pause(cx, 800).await;
        shot(cx, window, &directory, "split").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.open_all_bots(cx);
            desktop.gateway_menu = true;
            desktop.more_open = true;
        });
        pause(cx, 1500).await;
        shot(cx, window, &directory, "bots").await;
        let _ = window.update(cx, |desktop, _, cx| {
            desktop.gateway_menu = false;
            desktop.show_settings(cx);
            eprintln!("settings shown");
        });
        pause(cx, 1500).await;
        shot(cx, window, &directory, "settings").await;
        let _ = cx.update(|cx| cx.quit());
    })
    .detach();
}
