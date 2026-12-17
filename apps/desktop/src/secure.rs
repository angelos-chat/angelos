use std::{
    io::Read,
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use gpui::{AnyElement, App, FontWeight, Window, div, prelude::*};
use hermes_core::models::{SecretPrompt, SudoPrompt};
use zeroize::Zeroizing;

pub enum Prompt {
    Sudo(SudoPrompt),
    Secret(SecretPrompt),
}

impl Prompt {
    pub fn id(&self) -> &str {
        match self {
            Self::Sudo(prompt) => &prompt.request_id,
            Self::Secret(prompt) => &prompt.request_id,
        }
    }

    pub fn is_sudo(&self) -> bool {
        matches!(self, Self::Sudo(_))
    }

    fn title(&self) -> &'static str {
        if self.is_sudo() {
            "Sudo password required"
        } else {
            "Credential required"
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Sudo(prompt) => prompt.command.clone(),
            Self::Secret(prompt) => match (prompt.env_var.is_empty(), prompt.prompt.is_empty()) {
                (true, _) => prompt.prompt.clone(),
                (_, true) => prompt.env_var.clone(),
                _ => format!("{}\n{}", prompt.env_var, prompt.prompt),
            },
        }
    }

    pub fn dialog(&self) -> (String, String) {
        (self.title().into(), self.message())
    }
}

pub struct Card {
    pub prompt: Prompt,
    pub closed: bool,
    pub error: Option<String>,
    /// The owner skipped it rather than answering.
    pub skipped: bool,
}

impl Prompt {
    /// One line on where the answer goes.
    fn destination(&self) -> String {
        match self {
            Self::Sudo(_) => {
                "It is sent to the agent running this command and cached for this session.".into()
            }
            Self::Secret(prompt) if !prompt.env_var.is_empty() => format!(
                "It is stored as {} for this session and never shown in the chat.",
                prompt.env_var
            ),
            Self::Secret(_) => "It is sent to the agent and never shown in the chat.".into(),
        }
    }

    /// What it is for: a sudo prompt's command, a secret prompt's own words.
    fn subject(&self) -> Option<(String, bool)> {
        match self {
            Self::Sudo(prompt) => (!prompt.command.is_empty())
                .then(|| (format!("$ {}", prompt.command), true)),
            Self::Secret(prompt) => (!prompt.prompt.is_empty()).then(|| (prompt.prompt.clone(), false)),
        }
    }
}

impl Card {
    /// The card while it waits (README §2 "Sudo password and secrets"): like a question's, with a
    /// lock; where the answer goes; the command; Skip and Enter password… (the secure helper
    /// window). Answered: one quiet line.
    pub fn render(
        &self,
        enabled: bool,
        busy: bool,
        on_action: impl Fn(bool, &mut Window, &mut App) + Clone + 'static,
    ) -> AnyElement {
        use crate::theme;
        use gpui::px;
        let subject = self.prompt.subject();
        if self.closed {
            let words = match (self.skipped, self.prompt.is_sudo()) {
                (true, _) => "Skipped",
                (false, true) => "Password sent",
                (false, false) => "Credential sent",
            };
            return crate::approval::settled_row(
                "lock-keyhole",
                words,
                subject.filter(|(_, command)| *command).map(|(text, _)| text),
            );
        }
        let skip = on_action.clone();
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
                    .child(div().mt(px(1.)).child(theme::icon("lock-keyhole", 18., theme::text())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.prompt.title()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(theme::muted())
                                    .child(self.prompt.destination()),
                            ),
                    ),
            )
            .children(subject.map(|(text, command)| {
                div()
                    .rounded(px(10.))
                    .bg(theme::surface_alt())
                    .px(px(12.))
                    .py(px(9.))
                    .when(command, |line| {
                        line.font_family(theme::FONT_MONO).text_size(px(12.))
                    })
                    .child(text)
            }))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_size(px(12.)).text_color(theme::danger()).child(error)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .when(busy, |row| row.child(theme::busy_ring(14.)))
                    .child(
                        crate::clarify::ghost("skip-secure", "Skip", enabled)
                            .when(enabled, |button| {
                                button.on_click(move |_, window, cx| skip(true, window, cx))
                            }),
                    )
                    .child(
                        crate::clarify::primary(
                            "enter-secure",
                            if self.prompt.is_sudo() {
                                "Enter password…"
                            } else {
                                "Enter credential…"
                            },
                            enabled && !busy,
                        )
                        .when(enabled && !busy, |button| {
                            button.on_click(move |_, window, cx| on_action(false, window, cx))
                        }),
                    ),
            )
            .into_any_element()
    }
}

const PROMPT_TIMEOUT: Duration = Duration::from_secs(110);

/// Prompts for a secret via an isolated helper process running a native `NSAlert` +
/// `NSSecureTextField` (same pattern as `ssh::askpass`), avoiding `/usr/bin/osascript`.
/// The secret travels only over the helper's stdout pipe.
pub fn read(title: &str, prompt: &str) -> Result<Option<Zeroizing<String>>, String> {
    let exe = std::env::current_exe().map_err(|_| "Could not open secure input.".to_owned())?;
    let mut child = Command::new(exe)
        .env("HERMES_DESKTOP_SECURE_PROMPT", "1")
        .args([title, prompt])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not open secure input.".to_owned())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Could not open secure input.".to_owned())?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Zeroizing::new(Vec::new());
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + PROMPT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Ok(None);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err("Could not open secure input.".into());
            }
        }
    };
    let bytes = reader
        .join()
        .map_err(|_| "Secure input could not be read.".to_owned())?;
    if !status.success() {
        return Err("Could not open secure input.".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "Secure input could not be read.")?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text == "cancelled" {
        return Ok(None);
    }
    let Some(value) = text.strip_prefix("value:") else {
        return Err("Secure input could not be read.".into());
    };
    if value.is_empty() {
        return Err("Empty input was not submitted.".into());
    }
    Ok(Some(Zeroizing::new(value.to_owned())))
}

/// Runs in the helper child (`HERMES_DESKTOP_SECURE_PROMPT=1`) so the native modal `NSAlert` +
/// `NSSecureTextField` executes on the helper's main thread without blocking GPUI.
pub fn run_helper() -> ExitCode {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
        NSSecureTextField,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
    use std::io::Write;

    let mut args = std::env::args().skip(1);
    let title = args
        .next()
        .unwrap_or_else(|| "Credential required".to_owned());
    let prompt = args.next().unwrap_or_default();
    let base_info = if prompt.trim().is_empty() {
        title.clone()
    } else {
        prompt
    };
    let Some(main) = MainThreadMarker::new() else {
        return ExitCode::FAILURE;
    };
    let app = NSApplication::sharedApplication(main);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.activate();

    let mut note: Option<&str> = None;
    loop {
        let alert = NSAlert::new(main);
        alert.setMessageText(&NSString::from_str(&title));
        let info = match note {
            Some(extra) => format!("{base_info}\n\n{extra}"),
            None => base_info.clone(),
        };
        alert.setInformativeText(&NSString::from_str(&info));
        alert.addButtonWithTitle(&NSString::from_str("Submit"));
        alert.addButtonWithTitle(&NSString::from_str("Cancel"));
        let field = NSSecureTextField::initWithFrame(
            NSSecureTextField::alloc(main),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(280., 24.)),
        );
        alert.setAccessoryView(Some(&field));
        alert.layout();
        alert.window().setInitialFirstResponder(Some(&field));
        if alert.runModal() != NSAlertFirstButtonReturn {
            let mut out = std::io::stdout().lock();
            return if out.write_all(b"cancelled\n").is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        let answer = Zeroizing::new(field.stringValue().to_string());
        if answer.is_empty() {
            note = Some("Enter a value, or click Cancel.");
            continue;
        }
        let mut out = std::io::stdout().lock();
        return if out
            .write_all(b"value:")
            .and_then(|_| out.write_all(answer.as_bytes()))
            .and_then(|_| out.write_all(b"\n"))
            .is_ok()
        {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
}
