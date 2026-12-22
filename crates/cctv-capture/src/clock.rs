//! Kernel monotonic timestamps to wall clock.
use chrono::{DateTime, Utc};

fn read(clock: libc::clockid_t) -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid out pointer; both clocks used here always exist.
    unsafe { libc::clock_gettime(clock, &mut ts) };
    ts.tv_sec * 1_000_000 + ts.tv_nsec / 1_000
}

pub fn monotonic_us() -> i64 {
    read(libc::CLOCK_MONOTONIC)
}

/// Wall minus monotonic, in µs. Read per frame, so NTP steps and suspend are
/// picked up at once.
pub fn wall_offset_us() -> i64 {
    // The narrowest of a few bracketed reads: being preempted between the two
    // clocks would otherwise shift the result.
    (0..3)
        .map(|_| {
            let a = monotonic_us();
            let wall = read(libc::CLOCK_REALTIME);
            let b = monotonic_us();
            (b - a, wall - (a + b) / 2)
        })
        .min_by_key(|(width, _)| *width)
        .map(|(_, offset)| offset)
        .unwrap_or(0)
}

pub fn to_wall(mono_us: i64, offset_us: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(mono_us + offset_us).unwrap_or_else(Utc::now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_with_offset() {
        let t = to_wall(5_250_000, 1_700_000_000_000_000);
        assert_eq!(t.timestamp_micros(), 1_700_000_005_250_000);
    }

    #[test]
    fn now_round_trips() {
        let t = to_wall(monotonic_us(), wall_offset_us());
        assert!((Utc::now() - t).num_milliseconds().abs() < 50);
    }
}
