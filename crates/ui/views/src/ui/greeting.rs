//! The greeting on Home, by the time of day on this computer.

use chrono::Timelike;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DayPart {
    Morning,
    Afternoon,
    Evening,
}

impl DayPart {
    /// `hour`: 0 to 23. The evening lasts through the night.
    fn at(hour: u32) -> Self {
        match hour {
            5..=11 => Self::Morning,
            12..=17 => Self::Afternoon,
            _ => Self::Evening,
        }
    }

    pub(super) fn now() -> Self {
        Self::at(chrono::Local::now().hour())
    }

    /// With the user's name, if it is known.
    pub(super) fn greeting(self, name: Option<&str>) -> String {
        let key = match self {
            Self::Morning => "home.good_morning",
            Self::Afternoon => "home.good_afternoon",
            Self::Evening => "home.good_evening",
        };
        let greeting = duckify_i18n::t(key);
        match name {
            Some(name) => format!("{greeting}, {name}"),
            None => greeting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_parts_change_at_five_noon_and_six() {
        for (hours, part) in [
            (0..5, DayPart::Evening),
            (5..12, DayPart::Morning),
            (12..18, DayPart::Afternoon),
            (18..24, DayPart::Evening),
        ] {
            for hour in hours {
                assert_eq!(DayPart::at(hour), part, "{hour}");
            }
        }
    }
}
