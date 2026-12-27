//! The fade to silence before the sleep timer pauses the music.

use std::time::{Duration, Instant};

pub(crate) struct FadeOut {
    since: Instant,
    length: Duration,
}

impl FadeOut {
    pub(crate) fn new(length: Duration) -> Self {
        Self {
            since: Instant::now(),
            length,
        }
    }

    /// What the volume is multiplied by now.
    pub(crate) fn gain(&self) -> f32 {
        gain_at(self.since.elapsed(), self.length)
    }

    pub(crate) fn done(&self) -> bool {
        self.since.elapsed() >= self.length
    }
}

/// Squared, because loudness is not linear: a straight line sounds unchanged for most
/// of the time and then drops at the end.
fn gain_at(elapsed: Duration, length: Duration) -> f32 {
    if elapsed >= length {
        return 0.0;
    }
    (1.0 - elapsed.as_secs_f32() / length.as_secs_f32()).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_from_full_volume_to_silence() {
        let length = Duration::from_secs(20);
        assert_eq!(gain_at(Duration::ZERO, length), 1.0);
        assert_eq!(gain_at(length / 2, length), 0.25);
        assert_eq!(gain_at(length, length), 0.0);
        assert_eq!(gain_at(Duration::ZERO, Duration::ZERO), 0.0);
    }
}
