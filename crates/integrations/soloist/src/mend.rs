//! Soloist closes and opens its own output when the device changes. In the captured
//! audio that is a wave cut off into silence, and one that starts in its middle; both
//! are heard as pops.

/// Frames in which a cut fades away; about 5 ms.
const LENGTH: usize = 256;
/// Smaller steps to or from silence are not heard.
const AUDIBLE: f32 = 0.01;

#[derive(Default)]
pub(crate) struct Mender {
    /// The last frame as it was captured.
    before: [f32; 2],
    jump: [f32; 2],
    left: usize,
}

impl Mender {
    /// `audio` is stereo. Returns the number of cuts in it.
    pub(crate) fn mend(&mut self, audio: &mut [f32]) -> usize {
        let mut cuts = 0;
        for frame in audio.chunks_exact_mut(2) {
            let now = [frame[0], frame[1]];
            // Only a stopped or started output gives exact silence next to a loud sample.
            if (now == [0.0; 2]) != (self.before == [0.0; 2]) {
                let step = [self.before[0] - now[0], self.before[1] - now[1]];
                if step.iter().any(|s| s.abs() > AUDIBLE) {
                    // An unfinished fade goes on from where it is.
                    let part = self.part();
                    for (jump, step) in self.jump.iter_mut().zip(step) {
                        *jump = *jump * part + step;
                    }
                    self.left = LENGTH;
                    cuts += 1;
                }
            }
            self.before = now;
            if self.left > 0 {
                let part = self.part();
                frame[0] += self.jump[0] * part;
                frame[1] += self.jump[1] * part;
                self.left -= 1;
            }
        }
        cuts
    }

    fn part(&self) -> f32 {
        self.left as f32 / LENGTH as f32
    }

    /// What comes next does not follow on from the last audio.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(frames: std::ops::Range<usize>) -> Vec<f32> {
        frames
            .flat_map(|i| [(i as f32 * 0.05).sin() * 0.5, (i as f32 * 0.05).cos() * 0.5])
            .collect()
    }

    fn largest_step(audio: &[f32]) -> f32 {
        audio
            .iter()
            .zip(&audio[2..])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn audio_that_stops_and_starts_in_the_middle_of_a_wave_has_no_jump() {
        // Also with a silence shorter than the fade.
        for silence in [100, 1_000] {
            let mut audio = wave(0..1_010);
            audio.extend(vec![0.0; silence * 2]);
            audio.extend(wave(5_000..6_000));
            let plain = audio.clone();
            assert!(largest_step(&audio) > 0.4);
            let mut mender = Mender {
                before: [0.0, 0.5],
                ..Mender::default()
            };
            let cuts: usize = audio.chunks_mut(2 * 77).map(|p| mender.mend(p)).sum();
            assert_eq!(cuts, 2);
            // The wave itself moves by up to 0.025.
            assert!(largest_step(&audio) < 0.031, "{}", largest_step(&audio));
            assert_eq!(audio[..2_020], plain[..2_020]);
            let end = (1_010 + silence + LENGTH) * 2;
            assert_eq!(audio[end..], plain[end..]);
        }
    }

    #[test]
    fn quiet_ends_and_ordinary_audio_are_not_touched() {
        let mut audio = wave(1..2_000);
        audio.iter_mut().for_each(|s| *s *= 0.01);
        audio.extend([0.0; 200]);
        let plain = audio.clone();
        assert_eq!(Mender::default().mend(&mut audio), 0);
        assert_eq!(audio, plain);
    }
}
