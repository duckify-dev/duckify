//! The volume percent of Spotify Connect, and the gain it stands for.
//!
//! Inside Duckify a volume is always a gain (linear amplitude, 0.0 ..= 1.0). Connect
//! carries a percent, which is not one: 50 % is an eighth of the amplitude. That is the
//! curve Soloist plays with on Linux. With the same curve for every device, a level set
//! from one Duckify means the same gain, and the same slider position, in another.

/// The gain that a Connect volume of `percent` stands for.
pub fn gain_from_connect_percent(percent: u8) -> f32 {
    (f32::from(percent.min(100)) / 100.0).powi(3)
}

/// The Connect volume closest to `gain`.
pub fn connect_percent_from_gain(gain: f32) -> u8 {
    (gain.clamp(0.0, 1.0).cbrt() * 100.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_survives_the_way_there_and_back() {
        for percent in 0..=100 {
            let gain = gain_from_connect_percent(percent);
            assert_eq!(connect_percent_from_gain(gain), percent);
        }
        assert_eq!(gain_from_connect_percent(0), 0.0);
        assert_eq!(gain_from_connect_percent(50), 0.125);
        assert_eq!(gain_from_connect_percent(100), 1.0);
    }

    #[test]
    fn a_slider_position_survives_connect() {
        // The slider of the player bar: gain = position squared.
        for position in [0.1f32, 0.25, 0.5, 0.75, 0.9] {
            let percent = connect_percent_from_gain(position * position);
            let shown = gain_from_connect_percent(percent).sqrt();
            assert!((shown - position).abs() < 0.01, "{position}: {shown}");
        }
    }
}
