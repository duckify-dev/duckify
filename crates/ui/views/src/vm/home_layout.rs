//! Which sections Home shows, and in what order.

/// A part of Home that the user can move or hide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeSection {
    /// The most played songs.
    TopSongs,
    /// The large card: what plays now, or Liked Songs.
    NowPlaying,
    /// Albums, playlists and artists listened to lately.
    RecentlyPlayed,
    NewReleases,
    MadeForYou,
    TopMixes,
    TopArtists,
}

impl HomeSection {
    /// In the order of a new user's Home.
    pub const ALL: [Self; 7] = [
        Self::TopSongs,
        Self::NowPlaying,
        Self::RecentlyPlayed,
        Self::NewReleases,
        Self::MadeForYou,
        Self::TopMixes,
        Self::TopArtists,
    ];

    /// Its name in the settings file.
    pub fn id(self) -> &'static str {
        match self {
            Self::TopSongs => "top_songs",
            Self::NowPlaying => "now_playing",
            Self::RecentlyPlayed => "recently_played",
            Self::NewReleases => "new_releases",
            Self::MadeForYou => "made_for_you",
            Self::TopMixes => "top_mixes",
            Self::TopArtists => "top_artists",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.id() == id)
    }

    pub fn title(self) -> String {
        duckify_i18n::t(match self {
            Self::TopSongs => "home.top_songs",
            Self::NowPlaying => "home.now_playing",
            Self::RecentlyPlayed => "home.recently_played",
            Self::NewReleases => "home.new_releases",
            Self::MadeForYou => "home.made_for_you",
            Self::TopMixes => "home.top_mixes",
            Self::TopArtists => "home.artists",
        })
    }
}

/// Always has every section exactly once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeLayout {
    order: Vec<HomeSection>,
    hidden: Vec<HomeSection>,
}

impl Default for HomeLayout {
    fn default() -> Self {
        Self {
            order: HomeSection::ALL.to_vec(),
            hidden: Vec::new(),
        }
    }
}

impl HomeLayout {
    /// From the settings file, which may be edited by hand or written by another version.
    /// A section it does not mention comes after the one it follows by default.
    pub fn from_ids(order: &[String], hidden: &[String]) -> Self {
        let known = |ids: &[String]| {
            let mut out = Vec::new();
            for section in ids.iter().filter_map(|id| HomeSection::from_id(id)) {
                if !out.contains(&section) {
                    out.push(section);
                }
            }
            out
        };
        let mut order = known(order);
        for (i, section) in HomeSection::ALL.into_iter().enumerate() {
            if !order.contains(&section) {
                let before = i.checked_sub(1).map(|i| HomeSection::ALL[i]);
                let at = order.iter().position(|s| Some(*s) == before);
                order.insert(at.map_or(0, |at| at + 1), section);
            }
        }
        Self {
            order,
            hidden: known(hidden),
        }
    }

    /// The order and the hidden sections, for the settings file.
    pub fn ids(&self) -> (Vec<String>, Vec<String>) {
        let ids = |sections: &[HomeSection]| sections.iter().map(|s| s.id().into()).collect();
        (ids(&self.order), ids(&self.hidden))
    }

    /// All sections, also the hidden ones.
    pub fn order(&self) -> &[HomeSection] {
        &self.order
    }

    pub fn is_shown(&self, section: HomeSection) -> bool {
        !self.hidden.contains(&section)
    }

    pub fn shown(&self) -> impl Iterator<Item = HomeSection> + '_ {
        self.order.iter().copied().filter(|s| self.is_shown(*s))
    }

    pub fn show(&mut self, section: HomeSection, shown: bool) {
        self.hidden.retain(|s| *s != section);
        if !shown {
            self.hidden.push(section);
        }
    }

    /// Puts a section at `index` of the order.
    pub fn place(&mut self, section: HomeSection, index: usize) {
        self.order.retain(|s| *s != section);
        self.order.insert(index.min(self.order.len()), section);
    }
}

/// A section being dragged in Settings, and where it would land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionDrag {
    pub section: HomeSection,
    /// Its new index in the order; `None` = outside the list, so it stays where it was.
    pub to: Option<usize>,
}

impl SectionDrag {
    /// The layout if the section was let go now.
    pub fn applied(&self, layout: &HomeLayout) -> HomeLayout {
        let mut layout = layout.clone();
        if let Some(to) = self.to {
            layout.place(self.section, to);
        }
        layout
    }
}

#[cfg(test)]
mod tests {
    use super::HomeSection::*;
    use super::*;

    fn ids(sections: &[HomeSection]) -> Vec<String> {
        sections.iter().map(|s| s.id().into()).collect()
    }

    #[test]
    fn comes_back_from_the_settings_file() {
        let mut layout = HomeLayout::default();
        layout.place(TopArtists, 0);
        layout.show(NowPlaying, false);
        let (order, hidden) = layout.ids();
        assert_eq!(HomeLayout::from_ids(&order, &hidden), layout);
        assert_eq!(HomeLayout::from_ids(&[], &[]), HomeLayout::default());
    }

    #[test]
    fn a_file_with_mistakes_still_gives_every_section_once() {
        let mut order = ids(&[TopMixes, TopMixes, TopSongs]);
        order.push("from_a_newer_version".into());
        let layout = HomeLayout::from_ids(&order, &[]);
        // Those not mentioned follow their default neighbours.
        let expected = [
            TopMixes,
            TopArtists,
            TopSongs,
            NowPlaying,
            RecentlyPlayed,
            NewReleases,
            MadeForYou,
        ];
        assert_eq!(layout.order(), expected);
    }

    #[test]
    fn a_new_section_goes_into_a_layout_saved_before_it() {
        let saved = [
            TopMixes,
            NowPlaying,
            TopSongs,
            TopArtists,
            NewReleases,
            MadeForYou,
        ];
        let layout = HomeLayout::from_ids(&ids(&saved), &ids(&[NowPlaying]));
        assert_eq!(layout.order()[..3], [TopMixes, NowPlaying, RecentlyPlayed]);
        assert!(layout.is_shown(RecentlyPlayed));
        let others = layout.order().iter().filter(|s| **s != RecentlyPlayed);
        assert!(others.eq(&saved));
    }

    #[test]
    fn a_hidden_section_keeps_its_place() {
        let mut layout = HomeLayout::default();
        layout.show(NowPlaying, false);
        layout.show(NowPlaying, false);
        assert_eq!(layout.shown().nth(1), Some(RecentlyPlayed));
        layout.show(NowPlaying, true);
        assert_eq!(layout, HomeLayout::default());
    }

    #[test]
    fn a_dragged_section_lands_under_the_pointer() {
        let layout = HomeLayout::default();
        let drag = |to| SectionDrag {
            section: NowPlaying,
            to,
        };
        for to in 0..HomeSection::ALL.len() {
            assert_eq!(drag(Some(to)).applied(&layout).order()[to], NowPlaying);
        }
        assert_eq!(drag(None).applied(&layout), layout);
    }
}
