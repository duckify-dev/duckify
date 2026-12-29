//! Sample rate of the captured audio → rate of our output, including the small
//! difference between the clocks of the two devices.
//!
//! Most often there is neither: the audio is captured from the output it is played on.
//! It is then handed on unchanged, because converting it would be most of the work
//! Duckify does while it plays.

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

const CHUNK: usize = 256;
/// Largest correction of the rate; far below what can be heard as pitch.
const MAX_DRIFT: f64 = 0.004;
/// How far from a half the output buffer may get before it is steered back, and how
/// close is close enough. It gets there after a gap in the audio, or slowly when the
/// two clocks differ.
const MAX_OFF: f64 = 0.25;
const NEAR: f64 = 0.04;
/// Frames in which converted audio goes over to unchanged audio.
const BLEND: usize = 64;

pub(crate) struct RateMatcher {
    inner: SincFixedIn<f32>,
    from: u32,
    to: u32,
    /// Audio goes through as it is. Only with equal rates.
    direct: bool,
    input: [Vec<f32>; 2],
    /// The whole chunk before `input`, kept for the start of a conversion.
    before: [Vec<f32>; 2],
    output: Vec<Vec<f32>>,
    /// Converted frames that were already handed on unchanged.
    skip: usize,
    fill: f64,
}

impl RateMatcher {
    /// Stereo.
    pub(crate) fn new(from: u32, to: u32) -> Result<Self, String> {
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            // Half the work of cubic with 128, and as clean: errors stay below -130 dB.
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 1024,
            window: WindowFunction::BlackmanHarris2,
        };
        let ratio = f64::from(to) / f64::from(from.max(1));
        let inner = SincFixedIn::new(ratio, 1.0 + 2.0 * MAX_DRIFT, params, CHUNK, 2)
            .map_err(|e| e.to_string())?;
        let output = inner.output_buffer_allocate(true);
        Ok(Self {
            inner,
            from,
            to,
            direct: from == to,
            input: [Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)],
            before: [vec![0.0; CHUNK], vec![0.0; CHUNK]],
            output,
            skip: 0,
            fill: 0.5,
        })
    }

    pub(crate) fn matches(&self, from: u32, to: u32) -> bool {
        self.from == from && self.to == to
    }

    /// `fill` is how full the output buffer is; a half is the goal.
    pub(crate) fn steer(&mut self, fill: f32) {
        self.fill += (f64::from(fill) - self.fill) * 0.02;
        if self.direct {
            if (self.fill - 0.5).abs() <= MAX_OFF {
                return;
            }
            tracing::info!(
                fill = self.fill,
                "steering the output buffer back to a half"
            );
            self.convert_from_here();
        }
        // Until then the converted audio has to stay in step with what was handed on.
        if self.skip > 0 {
            return;
        }
        let drift = ((0.5 - self.fill) * 0.01).clamp(-MAX_DRIFT, MAX_DRIFT);
        let _ = self.inner.set_resample_ratio_relative(1.0 + drift, true);
    }

    /// Goes over to converting without a gap: the filter first gets the last audio, and
    /// what it makes of it again is left out.
    fn convert_from_here(&mut self) {
        self.direct = false;
        self.inner.reset();
        let made = self
            .inner
            .process_into_buffer(&self.before, &mut self.output, None)
            .map_or(0, |(_, n)| n);
        let handed_on = CHUNK + self.input[0].len();
        self.skip = handed_on.saturating_sub(made);
    }

    /// Whether the chunk just converted can be the last one.
    fn is_back(&self) -> bool {
        self.from == self.to && self.skip == 0 && (self.fill - 0.5).abs() < NEAR
    }

    /// Ends converting: blends the end of the `n` converted frames into the audio they
    /// were made of, and gives that audio from there on.
    fn go_direct(&mut self, n: usize) -> Vec<[f32; 2]> {
        let recent = [0, 1].map(|c| [&self.before[c][..], &self.input[c][..]].concat());
        let len = recent[0].len();
        // The filter is about half its length behind. Changes of the rate move that by a
        // part of a frame, so the exact place is where the two are most alike.
        let compared = n.min(CHUNK / 2);
        let unlike = |end: usize| -> f32 {
            (0..2)
                .flat_map(|c| {
                    let made = &self.output[c][n - compared..n];
                    made.iter().zip(&recent[c][end - compared..end])
                })
                .map(|(a, b)| (a - b) * (a - b))
                .sum()
        };
        let end = (len - 80..len - 48)
            .min_by(|a, b| unlike(*a).total_cmp(&unlike(*b)))
            .unwrap_or(len - 64);
        let blend = BLEND.min(n);
        for c in 0..2 {
            let made = &mut self.output[c][n - blend..n];
            for (i, (m, r)) in made.iter_mut().zip(&recent[c][end - blend..]).enumerate() {
                *m += (r - *m) * (i + 1) as f32 / blend as f32;
            }
        }
        tracing::info!(fill = self.fill, "the output buffer is back at a half");
        self.direct = true;
        (end..len).map(|i| [recent[0][i], recent[1][i]]).collect()
    }

    /// `samples` are whole stereo frames.
    pub(crate) fn push(&mut self, mut samples: &[f32], out: &mut Vec<f32>) {
        while !samples.is_empty() {
            let room = (CHUNK - self.input[0].len()) * 2;
            let (now, later) = samples.split_at(room.min(samples.len()));
            samples = later;
            for (c, input) in self.input.iter_mut().enumerate() {
                input.extend(now.chunks_exact(2).map(|f| f[c]));
            }
            if self.direct {
                out.extend_from_slice(now);
            }
            if self.input[0].len() == CHUNK {
                self.end_chunk(out);
            }
        }
    }

    fn end_chunk(&mut self, out: &mut Vec<f32>) {
        if !self.direct {
            match self
                .inner
                .process_into_buffer(&self.input, &mut self.output, None)
            {
                Ok((_, n)) => {
                    let rest = if self.is_back() {
                        self.go_direct(n)
                    } else {
                        Vec::new()
                    };
                    let skip = self.skip.min(n);
                    self.skip -= skip;
                    let both = self.output[0][skip..n].iter().zip(&self.output[1][skip..n]);
                    out.extend(both.flat_map(|(l, r)| [*l, *r]));
                    out.extend(rest.into_iter().flatten());
                }
                Err(e) => tracing::warn!(error = %e, "captured audio not converted"),
            }
        }
        std::mem::swap(&mut self.input, &mut self.before);
        self.input.iter_mut().for_each(Vec::clear);
    }

    pub(crate) fn reset(&mut self) {
        self.inner.reset();
        self.direct = self.from == self.to;
        self.input.iter_mut().for_each(Vec::clear);
        self.before.iter_mut().for_each(|b| b.fill(0.0));
        self.skip = 0;
        self.fill = 0.5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(i: usize) -> f32 {
        ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 0.5) as f32
    }

    fn converted(m: &mut RateMatcher, fill: f32) -> Vec<f32> {
        let mut out = Vec::new();
        for i in 0..48_000 {
            if i % 480 == 0 {
                m.steer(fill);
            }
            m.push(&[sine(i), -sine(i)], &mut out);
        }
        out
    }

    #[test]
    fn converts_rate_and_keeps_level_and_channels() {
        let mut m = RateMatcher::new(48_000, 44_100).unwrap();
        let out = converted(&mut m, 0.5);
        let frames = out.len() / 2;
        assert!((43_800..=44_200).contains(&frames), "{frames}");
        let tail = &out[frames / 2 * 2..];
        let peak = tail.iter().fold(0f32, |a, s| a.max(s.abs()));
        assert!((0.49..0.51).contains(&peak), "{peak}");
        assert!(tail.chunks(2).all(|f| (f[0] + f[1]).abs() < 1e-4));
    }

    #[test]
    fn empty_buffer_makes_more_audio_and_full_makes_less() {
        let low = converted(&mut RateMatcher::new(48_000, 48_000).unwrap(), 0.0).len();
        let high = converted(&mut RateMatcher::new(48_000, 48_000).unwrap(), 1.0).len();
        assert!(low > high + 200, "{low} {high}");
    }

    #[test]
    fn equal_rates_and_clocks_change_nothing() {
        let mut m = RateMatcher::new(48_000, 48_000).unwrap();
        for fill in [0.5, 0.35, 0.65] {
            let out = converted(&mut m, fill);
            let same = out.chunks(2).enumerate();
            assert_eq!(out.len(), 96_000);
            assert!(same
                .into_iter()
                .all(|(i, f)| f[0] == sine(i) && f[1] == -sine(i)));
        }
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        for to in [48_000, 44_100] {
            let audio: Vec<f32> = (0..9_600).flat_map(|i| [sine(i), -sine(i)]).collect();
            let converted = |frames: usize| {
                let mut m = RateMatcher::new(48_000, to).unwrap();
                let mut out = Vec::new();
                audio
                    .chunks(frames * 2)
                    .for_each(|piece| m.push(piece, &mut out));
                out
            };
            let whole = converted(audio.len());
            assert!(!whole.is_empty());
            assert!([1, 255, 480, 512, 1_000]
                .iter()
                .all(|n| converted(*n) == whole));
        }
    }

    #[test]
    fn starts_converting_without_a_gap_and_stops_after_a_reset() {
        // At different places within a chunk.
        for at in [1_000, 5_120, 9_983] {
            let mut m = RateMatcher::new(48_000, 48_000).unwrap();
            let mut out = Vec::new();
            for i in 0..12_000 {
                if i == at {
                    m.convert_from_here();
                }
                m.push(&[sine(i), -sine(i)], &mut out);
            }
            assert!(out.len() / 2 > 11_500);
            for (i, f) in out.chunks(2).enumerate() {
                assert!(
                    (f[0] - sine(i)).abs() < 1e-3,
                    "{at}: {i} {} {}",
                    f[0],
                    sine(i)
                );
            }
            m.reset();
            assert_eq!(converted(&mut m, 0.5).len(), 96_000);
        }
    }

    #[test]
    fn a_shifted_buffer_is_steered_back_and_then_left_alone() {
        // A model of the output buffer: 9600 frames, played at the same rate.
        for start in [0.1, 0.9] {
            let mut m = RateMatcher::new(48_000, 48_000).unwrap();
            let mut out = Vec::new();
            let mut fill = start * 9_600.0;
            let mut converted = 0;
            for i in 0..48_000 * 60 {
                if i % 960 == 0 {
                    m.steer(fill / 9_600.0);
                    converted += usize::from(!m.direct);
                }
                let before = out.len();
                m.push(&[sine(i), -sine(i)], &mut out);
                fill += (out.len() - before) as f32 / 2.0 - 1.0;
            }
            assert!(converted > 0 && m.direct, "{start}: {converted}");
            assert!((fill / 9_600.0 - 0.5).abs() < 0.1, "{start}: {fill}");
            // The sine never moves more than this in one frame, so there is no click.
            let step = 0.5 * 440.0 * std::f32::consts::TAU / 48_000.0 * 1.05;
            let largest = out
                .windows(3)
                .map(|f| (f[2] - f[0]).abs())
                .fold(0.0, f32::max);
            assert!(largest < step, "{start}: {largest} {step}");
        }
    }
}
