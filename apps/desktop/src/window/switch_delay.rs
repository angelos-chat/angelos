use std::time::Duration;

pub const DELAY: Duration = Duration::from_millis(400);

pub fn show_skeleton(revealed: bool, has_preview: bool) -> bool {
    revealed && !has_preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_switches_stay_quiet() {
        assert_eq!(DELAY, Duration::from_millis(400));
        assert!(!show_skeleton(false, false));
        assert!(show_skeleton(true, false));
    }

    #[test]
    fn cached_messages_always_win() {
        assert!(!show_skeleton(false, true));
        assert!(!show_skeleton(true, true));
    }
}
