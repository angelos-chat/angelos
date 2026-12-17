mod address;
mod alert_counts;
mod approval;
mod attachments;
mod background_work;
mod bot_mark;
mod bot_mark_paths;
mod bot_row;
mod row_scroll;
mod bots;
mod chat_open;
mod chat_submit;
mod chat_view;
mod chat_tools;
mod clip;
mod clarify;
mod code_view;
mod code_view_model;
mod composer;
mod composer_history;
mod composing;
mod connect_state;
mod draft_store;
mod gateway;
mod gateway_auth;
mod group_drafts;
mod groups;
mod kanban_model;
mod links;
mod markdown;
mod media;
mod media_store;
mod motion;
mod notice;
mod player;
mod notifications;
mod p2p;
use p2p::pairing;
mod palette;
mod preview_model;
mod preview_pane;
mod preview_view;
mod reply_text;
mod secure;
mod select;
mod services;
mod settings;
mod settings_config;
mod settings_device;
mod settings_nav;
mod settings_status;
mod share;
mod slash;
mod smoke;
mod ssh;
mod store;
mod text_mask;
mod theme;
mod transcript;
mod workspace;
mod workspace_scope;

use std::{path::PathBuf, process::ExitCode};

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, actions,
    prelude::*, px, size,
};

mod window;

actions!(hermes, [Quit]);

fn main() -> ExitCode {
    if std::env::var_os("HERMES_DESKTOP_ASKPASS").is_some() {
        return ssh::askpass();
    }
    if std::env::var_os("HERMES_DESKTOP_SECURE_PROMPT").is_some() {
        return secure::run_helper();
    }

    let mut args = std::env::args_os().skip(1).peekable();
    let smoke = args.peek().is_some_and(|arg| arg == "--live-smoke");
    if smoke {
        args.next();
    }
    let directory = match (args.next(), args.next(), args.next()) {
        (None, None, None) => {
            let Some(home) = std::env::var_os("HOME") else {
                eprintln!("HOME is unset. Use --config-dir DIRECTORY.");
                return ExitCode::FAILURE;
            };
            PathBuf::from(home).join("Library/Application Support/HermesNative")
        }
        (Some(flag), Some(directory), None) if flag == "--config-dir" => PathBuf::from(directory),
        (Some(flag), None, None) if flag == "--help" || flag == "-h" => {
            println!("hermes-desktop [--live-smoke] [--config-dir DIRECTORY]");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("Usage: hermes-desktop [--live-smoke] [--config-dir DIRECTORY]");
            return ExitCode::FAILURE;
        }
    };

    if smoke {
        return match smoke::run(directory) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Live smoke check: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let app = gpui_platform::application().with_assets(theme::Assets);
    app.on_open_urls(|urls| {
        p2p::pair_link_queue::enqueue_urls(urls);
    });
    app.run(move |cx: &mut App| {
            services::install_services_provider();
            theme::register_fonts(cx);
            composer::bind_keys(cx);
            code_view::bind_keys(cx);
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-.", window::StopReply, None),
                KeyBinding::new("cmd-,", window::ShowSettings, None),
                KeyBinding::new("cmd-k", window::ShowPalette, None),
                KeyBinding::new("escape", window::ClosePalette, None),
                KeyBinding::new("cmd-n", window::NewChat, None),
                // With no field focused, ⌘C copies the selected chat text.
                KeyBinding::new("cmd-c", composer::Copy, None),
                // On the P2P add-gateway form, ⌘V pastes a QR image/file/code even when no text
                // field is focused.
                KeyBinding::new("cmd-v", composer::Paste, Some("P2pPairingForm")),
                KeyBinding::new("cmd-w", window::CloseTab, None),
                KeyBinding::new("cmd-alt-left", window::MoveTabLeft, None),
                KeyBinding::new("cmd-alt-right", window::MoveTabRight, None),
                KeyBinding::new("cmd-alt-up", window::FocusPromptToast, None),
                KeyBinding::new("cmd-}", window::NextTab, None),
                KeyBinding::new("cmd-{", window::PreviousTab, None),
                KeyBinding::new("cmd-\\", window::ToggleSplit, None),
                KeyBinding::new("tab", window::FocusNext, None),
                KeyBinding::new("shift-tab", window::FocusPrev, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_app_quit(|_| {
                ssh::close_all();
                p2p::shutdown();
                async {}
            })
            .detach();
            p2p::system::observe();
            cx.set_menus([
                Menu::new("Angelos").items([
                    MenuItem::action("Settings…", window::ShowSettings),
                    MenuItem::action("Quit Angelos", Quit),
                ]),
                Menu::new("File").items([
                    MenuItem::action("New Chat", window::NewChat),
                    MenuItem::action("Close Tab", window::CloseTab),
                ]),
                Menu::new("Edit").items([
                    MenuItem::action("Undo", composer::Undo),
                    MenuItem::action("Redo", composer::Redo),
                    MenuItem::separator(),
                    MenuItem::action("Cut", composer::Cut),
                    MenuItem::action("Copy", composer::Copy),
                    MenuItem::action("Paste", composer::Paste),
                    MenuItem::action("Select All", composer::SelectAll),
                ]),
                Menu::new("View").items([
                    MenuItem::action("Search…", window::ShowPalette),
                    MenuItem::action("Split View", window::ToggleSplit),
                    MenuItem::action("Next Tab", window::NextTab),
                    MenuItem::action("Previous Tab", window::PreviousTab),
                    MenuItem::action("Move Tab Left", window::MoveTabLeft),
                    MenuItem::action("Move Tab Right", window::MoveTabRight),
                ]),
            ]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1080.), px(760.)), cx);
            let mut options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Angelos".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(gpui::point(px(13.), px(13.))),
                }),
                window_min_size: Some(size(px(820.), px(520.))),
                ..Default::default()
            };
            let saved = store::Store::new(&directory).state();
            window::memory::restore_window(&mut options, saved.window.as_ref(), cx);
            cx.open_window(options, |window, cx| {
                // Redrawn when macOS switches between light and dark.
                window
                    .observe_window_appearance(|window, _| window.refresh())
                    .detach();
                cx.new(|cx| {
                    cx.observe_window_bounds(
                        window,
                        |desktop: &mut window::Desktop, window, cx| {
                            desktop.window_moved(window, cx)
                        },
                    )
                    .detach();
                    // Redrawn on coming to the front: what is now looked at is taken back, and
                    // external `hermes-p2p://` links route to the frontmost active window.
                    cx.observe_window_activation(
                        window,
                        |desktop: &mut window::Desktop, window, cx| {
                            desktop.window_activation_changed(window, cx);
                        },
                    )
                    .detach();
                    window::Desktop::new(directory, Some(window), cx)
                })
            })
            .expect("open Hermes window");
            cx.activate(true);
            // macOS is asked to let the app notify only while Settings ▸ Notifications is on.
            notifications::authorize(saved.notifications.enabled);
            #[cfg(feature = "snapshots")]
            window::snapshot::start(cx);
        });
    ExitCode::SUCCESS
}
