//! The line under a chat's title (spec §8), as parts: no words. Each app writes its own words
//! ("Running", "N tools", the separator) in the reader's language around them. Pure; time is an
//! argument, never read from a clock.

/// Which header the line is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum HeaderPlatform {
    /// Its pills already show the model and effort: a running turn shows its tools and time.
    Desktop,
    /// A running turn shows the model (and the effort where there is room); between turns, the
    /// connection as the app already words it.
    Phone,
}

/// What the line shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum HeaderState {
    /// No line.
    Hidden,
    /// Between turns on a phone: `HeaderStatus::connection`.
    Idle,
    /// A turn is running: the app's word for it, then the parts that are present.
    Running,
}

/// What the app knows when the line may change. Nothing here comes new from the gateway.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct HeaderStatusInput {
    /// A turn is running.
    pub busy: bool,
    pub platform: HeaderPlatform,
    /// The name the composer's model pill shows for this chat.
    #[uniffi(default = None)]
    pub model: Option<String>,
    /// The effort pill's label.
    #[uniffi(default = None)]
    pub effort: Option<String>,
    /// A phone with room for the effort (Android); iOS's narrow bar passes false.
    #[uniffi(default = true)]
    pub include_effort: bool,
    /// Tools running in this turn (desktop).
    #[uniffi(default = 0)]
    pub running_tools: u32,
    /// Seconds since the turn started (desktop).
    #[uniffi(default = 0.0)]
    pub elapsed_seconds: f64,
    /// The connection as the app's connection indicator already words it (`casa · P2P`); none when
    /// the app has no such short wording.
    #[uniffi(default = None)]
    pub idle_connection: Option<String>,
}

/// The line's parts. Text parts are trimmed and present only when not blank.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HeaderStatus {
    pub state: HeaderState,
    /// Running on a phone: the model.
    pub model: Option<String>,
    /// Running on a phone with room for it, after a model: the effort.
    pub effort: Option<String>,
    /// Running on the desktop: tools running (the app words `1 tool` / `N tools`; 0 shows nothing).
    pub tool_count: u32,
    /// Running on the desktop: the turn's time (`format_elapsed`).
    pub elapsed: Option<ElapsedParts>,
    /// Idle on a phone: the connection words.
    pub connection: Option<String>,
}

/// The status line for `input`.
#[uniffi::export]
pub fn chat_header_status(input: HeaderStatusInput) -> HeaderStatus {
    let hidden = HeaderStatus {
        state: HeaderState::Hidden,
        model: None,
        effort: None,
        tool_count: 0,
        elapsed: None,
        connection: None,
    };
    match (input.busy, input.platform) {
        (false, HeaderPlatform::Desktop) => hidden,
        (false, HeaderPlatform::Phone) => match shown(input.idle_connection) {
            Some(connection) => HeaderStatus {
                state: HeaderState::Idle,
                connection: Some(connection),
                ..hidden
            },
            None => hidden,
        },
        (true, HeaderPlatform::Desktop) => HeaderStatus {
            state: HeaderState::Running,
            tool_count: input.running_tools,
            elapsed: Some(format_elapsed(input.elapsed_seconds)),
            ..hidden
        },
        (true, HeaderPlatform::Phone) => {
            let model = shown(input.model);
            let effort = if model.is_some() && input.include_effort {
                shown(input.effort)
            } else {
                None
            };
            HeaderStatus {
                state: HeaderState::Running,
                model,
                effort,
                ..hidden
            }
        }
    }
}

/// A running time split for display, rounded down to the tenth: a timer never shows time that
/// has not passed yet.
///
/// Under a minute (`minutes == 0`) the header shows `{whole_seconds}.{tenths}s` (`6.1s`); from a
/// minute, `{minutes}m {seconds_of_minute:02}s` (`1m 05s`). The Thinking row always shows
/// `{whole_seconds}.{tenths}s` (`75.3s`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct ElapsedParts {
    /// Whole seconds passed.
    pub whole_seconds: u64,
    /// Tenths of a second passed beyond `whole_seconds`, 0–9.
    pub tenths: u32,
    /// Whole minutes passed.
    pub minutes: u64,
    /// Seconds passed beyond `minutes`, 0–59.
    pub seconds_of_minute: u32,
}

/// `seconds` (since a turn or a thought began) as `ElapsedParts`. Negative or not a number counts
/// as 0.
#[uniffi::export]
pub fn format_elapsed(seconds: f64) -> ElapsedParts {
    let total_tenths = if seconds > 0.0 {
        (seconds * 10.0).floor() as u64
    } else {
        0
    };
    let whole_seconds = total_tenths / 10;
    ElapsedParts {
        whole_seconds,
        tenths: (total_tenths % 10) as u32,
        minutes: whole_seconds / 60,
        seconds_of_minute: (whole_seconds % 60) as u32,
    }
}

fn shown(text: Option<String>) -> Option<String> {
    let text = text?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
