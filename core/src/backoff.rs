//! Reconnect backoff, as `apps/shared/src/reconnect-backoff.ts`: full-jitter exponential.
//!
//! Each attempt sleeps a random duration in `[0, min(cap, base * 2^attempt))`, so clients that
//! dropped together (a gateway restart) do not redial in lockstep.

use std::time::Duration;

use rand::Rng;

/// Exponent clamp, as upstream (`MAX_EXPONENT`): keeps the arithmetic finite.
const MAX_EXPONENT: u32 = 32;

/// The ceiling of attempt `attempt` (0-indexed): `min(cap_ms, base_ms * 2^attempt)`.
pub fn backoff_ceiling_ms(attempt: u32, base_ms: u64, cap_ms: u64) -> u64 {
    let factor = 1u64.checked_shl(attempt.min(MAX_EXPONENT)).unwrap_or(u64::MAX);
    base_ms.saturating_mul(factor).min(cap_ms)
}

/// Delay before reconnect attempt `attempt`: uniformly random below the ceiling (full jitter).
pub fn reconnect_delay_ms(attempt: u32, base_ms: u64, cap_ms: u64) -> u64 {
    let ceiling = backoff_ceiling_ms(attempt, base_ms, cap_ms);
    if ceiling == 0 {
        0
    } else {
        rand::thread_rng().gen_range(0..ceiling)
    }
}

/// A socket that stayed open at least `stable` resets the ladder; one that opened and died
/// sooner (an accept-then-close proxy) counts as a failed attempt (`isStableOpen`).
pub fn is_stable_open(open_for: Duration, stable: Duration) -> bool {
    open_for >= stable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_doubles_up_to_the_cap() {
        let ladder: Vec<u64> = (0..8).map(|a| backoff_ceiling_ms(a, 300, 15_000)).collect();
        assert_eq!(ladder, vec![300, 600, 1200, 2400, 4800, 9600, 15_000, 15_000]);
        assert_eq!(backoff_ceiling_ms(5_000, 300, 15_000), 15_000, "huge attempts stay finite");
    }

    #[test]
    fn jittered_delay_stays_below_the_ceiling() {
        for attempt in 0..10 {
            for _ in 0..50 {
                assert!(reconnect_delay_ms(attempt, 300, 15_000) < backoff_ceiling_ms(attempt, 300, 15_000));
            }
        }
        assert_eq!(reconnect_delay_ms(3, 0, 15_000), 0);
    }

    #[test]
    fn short_lived_opens_do_not_reset_the_ladder() {
        assert!(!is_stable_open(Duration::from_millis(4_999), Duration::from_secs(5)));
        assert!(is_stable_open(Duration::from_secs(5), Duration::from_secs(5)));
    }
}
