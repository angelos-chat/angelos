//! Keep the last button shape while it retracts, including when a scroll reverses mid-flight.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct ScrollButton {
    shown: bool,
    unseen: bool,
    transition: Option<(Instant, f32)>,
}

pub(crate) struct Frame {
    pub unseen: bool,
    pub progress: f32,
    pub animating: bool,
}

impl ScrollButton {
    pub fn frame(
        &mut self,
        now: Instant,
        shown: bool,
        unseen: bool,
        duration: Duration,
        ease: impl Fn(f32) -> f32,
    ) -> Option<Frame> {
        let target = if self.shown { 1. } else { 0. };
        let mut progress = target;
        if let Some((start, from)) = self.transition {
            let elapsed = now.duration_since(start);
            if elapsed >= duration {
                self.transition = None;
            } else {
                let t = elapsed.as_secs_f32() / duration.as_secs_f32();
                progress = from + (target - from) * ease(t);
            }
        }
        let progress = progress.clamp(0., 1.);
        if shown != self.shown {
            self.shown = shown;
            let next = if shown { 1. } else { 0. };
            self.transition = (progress != next).then_some((now, progress));
        }
        if shown {
            self.unseen = unseen;
        }
        (shown || self.transition.is_some()).then_some(Frame {
            unseen: self.unseen,
            progress,
            animating: self.transition.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retracts_the_same_shape_then_unmounts() {
        let mut button = ScrollButton::default();
        let start = Instant::now();
        let mut frame = |ms, shown, unseen| {
            button.frame(
                start + Duration::from_millis(ms),
                shown,
                unseen,
                Duration::from_millis(100),
                |t| t,
            )
        };
        assert!(frame(0, false, false).is_none());
        assert_eq!(frame(1, true, false).unwrap().progress, 0.);
        let settled = frame(101, true, true).unwrap();
        assert!(!settled.animating);
        assert_eq!(settled.progress, 1.);
        assert!(frame(102, false, false).unwrap().unseen);
        assert_eq!(frame(152, false, false).unwrap().progress, 0.5);
        assert!(frame(202, false, false).is_none());
    }

    #[test]
    fn immediate_reversal_needs_no_more_frames() {
        let mut button = ScrollButton::default();
        let start = Instant::now();
        let mut frame = |ms, shown| {
            button.frame(
                start + Duration::from_millis(ms),
                shown,
                false,
                Duration::from_millis(100),
                |t| t,
            )
        };
        assert!(frame(0, true).unwrap().animating);
        assert!(frame(0, false).is_none());
        assert!(frame(1, true).unwrap().animating);
        assert!(frame(101, false).unwrap().animating);
        assert!(!frame(101, true).unwrap().animating);
    }

    #[test]
    fn reversing_does_not_jump() {
        let mut button = ScrollButton::default();
        let start = Instant::now();
        let mut progress = |ms, shown| {
            button
                .frame(
                    start + Duration::from_millis(ms),
                    shown,
                    false,
                    Duration::from_millis(100),
                    |t| t,
                )
                .unwrap()
                .progress
        };
        progress(0, true);
        assert_eq!(progress(50, false), 0.5);
        assert_eq!(progress(100, true), 0.25);
        assert_eq!(progress(200, true), 1.);
    }
}
