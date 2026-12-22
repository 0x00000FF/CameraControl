//! Whether somebody is in view, as vision reports it. Recording goes on for
//! them even when they stand too still, or are too small, to count as motion.
use tokio::sync::watch;

/// A report counts for so long. Vision looks at people who stand still twice a
/// second, so one missed look is bridged. If vision stalls or dies, reports
/// stop, and recording ends as after motion.
const HOLD_US: i64 = 1_500_000;

pub struct Person {
    /// `Frame::seq` of the latest frame with somebody in it.
    reports: watch::Receiver<u64>,
    frame_us: i64,
    seen_us: Option<i64>,
}

impl Person {
    pub fn new(reports: watch::Receiver<u64>, fps: u32) -> Self {
        Self {
            reports,
            frame_us: 1_000_000 / i64::from(fps.max(1)),
            seen_us: None,
        }
    }

    /// Asked for every frame; never waits.
    pub fn in_view(&mut self, seq: u64, mono_us: i64) -> bool {
        if self.reports.has_changed().unwrap_or(false) {
            let seen = *self.reports.borrow_and_update();
            // A number still to come is from before capture was restarted.
            if (1..=seq).contains(&seen) {
                let age = i64::try_from(seq - seen).unwrap_or(i64::MAX);
                let at = mono_us.saturating_sub(age.saturating_mul(self.frame_us));
                self.seen_us = self.seen_us.max(Some(at));
            }
        }
        self.seen_us
            .is_some_and(|t| (0..=HOLD_US).contains(&(mono_us - t)))
    }

    pub fn reset(&mut self) {
        self.seen_us = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At 10 fps: the frames for which somebody counts as in view, when these
    /// frames are reported, each `late` frames afterwards.
    fn held(reported: &[u64], late: u64, until: u64) -> Vec<u64> {
        let (tx, rx) = watch::channel(0);
        let mut p = Person::new(rx, 10);
        (1..=until)
            .filter(|&n| {
                if let Some(seq) = n.checked_sub(late)
                    && reported.contains(&seq)
                {
                    tx.send_replace(seq);
                }
                p.in_view(n, n as i64 * 100_000)
            })
            .collect()
    }

    #[test]
    fn holds_between_reports_and_ends_after_the_last() {
        // Twice a second, with one look missed at frame 20.
        assert_eq!(
            held(&[5, 10, 15, 25, 30], 0, 100),
            (5..=45).collect::<Vec<_>>()
        );
        // Counted from the frame that was looked at, not from the report.
        assert_eq!(held(&[5, 10], 3, 100), (8..=25).collect::<Vec<_>>());
    }

    #[test]
    fn a_stalled_or_dead_vision_does_not_keep_it_going() {
        // Reports of ever the same frame, or of one long past.
        let (tx, rx) = watch::channel(0);
        let mut p = Person::new(rx, 10);
        let held = (1..=600u64)
            .filter(|&n| {
                if n >= 10 {
                    tx.send_replace(10);
                }
                p.in_view(n, n as i64 * 100_000)
            })
            .count();
        assert_eq!(held, 16);
        drop(tx);
        assert!(!p.in_view(601, 60_100_000));
    }

    #[test]
    fn reports_from_another_run_of_capture_are_ignored() {
        let (tx, rx) = watch::channel(5000);
        let mut p = Person::new(rx, 10);
        tx.send_replace(5000);
        assert!((1..=6000).all(|n| !p.in_view(n, n as i64 * 100_000)));
        tx.send_replace(5999);
        assert!(p.in_view(6001, 600_100_000));
        p.reset();
        assert!(!p.in_view(6002, 600_200_000));
    }
}
