//! Joins two pieces of audio that do not belong together without a pop.

/// Frames in which the jump between the pieces fades away; about 5 ms.
const LENGTH: usize = 256;

/// The jump is added to the new piece, less and less, so the wave goes on from where the
/// old one stopped.
pub(crate) struct Joint {
    channels: usize,
    last: Vec<f32>,
    jump: Vec<f32>,
    left: usize,
}

impl Joint {
    pub(crate) fn new(channels: usize) -> Self {
        let channels = channels.max(1);
        Self {
            channels,
            last: vec![0.0; channels],
            jump: vec![0.0; channels],
            left: 0,
        }
    }

    /// The output is silent now.
    pub(crate) fn silence(&mut self) {
        self.last.fill(0.0);
        self.left = 0;
    }

    /// Whole frames that go to the output next. `cut`: they do not follow on from the last.
    pub(crate) fn pass(&mut self, audio: &mut [f32], cut: bool) {
        if cut && audio.len() >= self.channels {
            for (c, jump) in self.jump.iter_mut().enumerate() {
                *jump = self.last[c] - audio[c];
            }
            self.left = LENGTH;
        }
        for frame in audio.chunks_exact_mut(self.channels).take(self.left) {
            let part = self.left as f32 / LENGTH as f32;
            for (s, jump) in frame.iter_mut().zip(&self.jump) {
                *s += jump * part;
            }
            self.left -= 1;
        }
    }

    /// What the output took of it.
    pub(crate) fn wrote(&mut self, audio: &[f32]) {
        if let Some(frame) = audio.chunks_exact(self.channels).last() {
            self.last.copy_from_slice(frame);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_goes_on_from_the_last_frame_and_fades_into_the_new_audio() {
        let mut joint = Joint::new(2);
        joint.wrote(&[0.0, 0.0, 0.8, -0.8]);
        // In pieces shorter than the joint.
        let mut out = Vec::new();
        for i in 0..4 {
            let mut audio = [-0.5, 0.5].repeat(100);
            joint.pass(&mut audio, i == 0);
            joint.wrote(&audio);
            out.extend(audio);
        }
        assert!((out[0] - 0.8).abs() < 1e-6 && (out[1] + 0.8).abs() < 1e-6);
        assert!(out
            .chunks(2)
            .zip(out[2..].chunks(2))
            .all(|(a, b)| { (a[0] - b[0]).abs() < 0.006 && (a[1] - b[1]).abs() < 0.006 }));
        assert_eq!(out[2 * LENGTH..], [-0.5, 0.5].repeat(400 - LENGTH));
    }

    #[test]
    fn audio_that_follows_on_is_not_touched() {
        let mut joint = Joint::new(2);
        joint.wrote(&[0.8, 0.8]);
        let mut audio = [-0.5; 8];
        joint.pass(&mut audio, false);
        assert_eq!(audio, [-0.5; 8]);
    }
}
