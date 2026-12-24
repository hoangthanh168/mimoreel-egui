//! When to replace a lost graphics device, and when to give up on it.

use core::time::Duration;
use std::time::Instant;

/// Losses in a row before the app is closed (in an orderly way: it is saved first). With the
/// waits between the tries this is most of a minute.
const MAX_LOSSES: u32 = 12;

/// The longest wait between two tries.
const MAX_DELAY: Duration = Duration::from_secs(5);

/// A device that has painted this long is healthy: the losses before it no longer count.
const HEALTHY: Duration = Duration::from_secs(10);

/// Too many losses in a row.
#[derive(Debug, PartialEq, Eq)]
pub struct GiveUp;

/// The losses of the graphics device in a row. A failed try to replace it is one too.
#[derive(Debug, Default)]
pub struct DeviceRecovery {
    losses: u32,

    /// Set from a loss until the next painted frame.
    next_try: Option<Instant>,

    /// Set from the first frame painted after a loss.
    painting_since: Option<Instant>,
}

impl DeviceRecovery {
    /// The device was lost, or replacing it failed. The first loss is made good at once; after
    /// that whatever took the device (memory, a driver restart) gets time to pass.
    pub fn lost(&mut self, now: Instant) -> Result<(), GiveUp> {
        self.losses = self.losses.saturating_add(1);
        self.painting_since = None;
        let delay = match self.losses {
            1 => Duration::ZERO,
            n => Duration::from_secs(1 << (n - 2).min(3)).min(MAX_DELAY),
        };
        self.next_try = Some(now + delay);
        if MAX_LOSSES <= self.losses {
            Err(GiveUp)
        } else {
            Ok(())
        }
    }

    /// Is a lost device being replaced?
    pub fn in_progress(&self) -> bool {
        self.next_try.is_some()
    }

    /// How long until the device may be (re)created. Zero when there is nothing to wait for.
    pub fn wait(&self, now: Instant) -> Duration {
        self.next_try
            .map_or(Duration::ZERO, |at| at.saturating_duration_since(now))
    }

    /// A frame was painted.
    pub fn painted(&mut self, now: Instant) {
        self.next_try = None;
        if self.losses > 0 {
            let since = *self.painting_since.get_or_insert(now);
            if HEALTHY <= now.saturating_duration_since(since) {
                *self = Self::default();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_loss_is_made_good_at_once_and_later_ones_wait() {
        let now = Instant::now();
        let mut recovery = DeviceRecovery::default();
        assert!(!recovery.in_progress());

        let mut waits = Vec::new();
        for _ in 0..6 {
            recovery.lost(now).unwrap();
            assert!(recovery.in_progress());
            waits.push(recovery.wait(now).as_secs());
        }
        assert_eq!(waits, [0, 1, 2, 4, 5, 5]);
        assert_eq!(
            recovery.wait(now + Duration::from_secs(9)),
            Duration::ZERO,
            "due once the wait is over"
        );
    }

    #[test]
    fn a_device_lost_right_after_every_recovery_is_given_up() {
        let mut now = Instant::now();
        let mut recovery = DeviceRecovery::default();
        for _ in 1..MAX_LOSSES {
            assert_eq!(recovery.lost(now), Ok(()));
            now += Duration::from_secs(1);
            recovery.painted(now);
            assert!(!recovery.in_progress());
        }
        assert_eq!(recovery.lost(now), Err(GiveUp));
    }

    #[test]
    fn losses_long_ago_do_not_count() {
        let mut now = Instant::now();
        let mut recovery = DeviceRecovery::default();
        for _ in 0..3 * MAX_LOSSES {
            assert_eq!(recovery.lost(now), Ok(()));
            assert_eq!(recovery.wait(now), Duration::ZERO);
            recovery.painted(now);
            now += HEALTHY;
            recovery.painted(now);
        }
    }
}
