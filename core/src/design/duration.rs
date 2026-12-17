//! One duration format for every time a chat shows (rule R1): Thinking, a tool's running and
//! finished time, a run's total, the header, the processes row. As parts, no words: each app
//! writes the units in the reader's language around them. Pure; time is an argument.
//!
//! Under a minute: tenths, rounded **down** (a timer never shows time that has not passed):
//! `0.8s`, `4.2s`, `59.9s`. From a minute: `1m 05s`. From an hour: `1h 02m`. Processes run for
//! minutes and show whole seconds (`12s`). A finished duration never reads `0.0s`: under a tenth
//! it is `<0.1s`.

/// How a duration is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum DurationStyle {
    /// A time still running: Thinking, a running call, a run since it began, the header.
    Tenths,
    /// A time that is over: "Thought for", a finished call, a run's total. Like `Tenths`, but
    /// under a tenth of a second it is `DurationForm::UnderTenth` (`<0.1s`), never `0.0s`.
    Finished,
    /// Whole seconds under a minute (`12s`), then like `Tenths`: background processes.
    Whole,
}

/// Which shape the duration takes; the app writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum DurationForm {
    /// Under a minute: `{seconds}.{tenths}s` (`4.2s`), or `{seconds}s` when `tenths` is none
    /// (`DurationStyle::Whole`).
    Seconds,
    /// From a minute: `{minutes}m {seconds:02}s` (`1m 05s`).
    Minutes,
    /// From an hour: `{hours}h {minutes:02}m` (`1h 02m`).
    Hours,
    /// A finished duration under a tenth of a second: `<0.1s`.
    UnderTenth,
}

/// A duration split for display, rounded down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct DurationParts {
    pub form: DurationForm,
    /// Whole hours (`Hours`).
    pub hours: u64,
    /// Minutes past the hour, 0–59 (`Minutes`, `Hours`).
    pub minutes: u32,
    /// Seconds past the minute, 0–59 (`Seconds`, `Minutes`).
    pub seconds: u32,
    /// Tenths of a second past `seconds`, 0–9: `Seconds` in the `Tenths` and `Finished` styles.
    pub tenths: Option<u32>,
}

/// `seconds` in `style`. Negative or not a number counts as 0.
#[uniffi::export]
pub fn format_duration(seconds: f64, style: DurationStyle) -> DurationParts {
    let seconds = if seconds > 0.0 { seconds } else { 0.0 };
    // The same rounding as `format_elapsed`: whole tenths that have passed.
    let total_tenths = (seconds * 10.0).floor() as u64;
    let whole = total_tenths / 10;
    let parts = |form, hours, minutes, seconds, tenths| DurationParts {
        form,
        hours,
        minutes,
        seconds,
        tenths,
    };
    if style == DurationStyle::Finished && total_tenths == 0 {
        return parts(DurationForm::UnderTenth, 0, 0, 0, None);
    }
    if whole < 60 {
        let tenths = (style != DurationStyle::Whole).then_some((total_tenths % 10) as u32);
        return parts(DurationForm::Seconds, 0, 0, whole as u32, tenths);
    }
    if whole < 3600 {
        return parts(
            DurationForm::Minutes,
            0,
            (whole / 60) as u32,
            (whole % 60) as u32,
            None,
        );
    }
    let minutes = whole / 60;
    parts(
        DurationForm::Hours,
        minutes / 60,
        (minutes % 60) as u32,
        0,
        None,
    )
}
