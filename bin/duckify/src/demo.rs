//! What `--demo` plays: tones and a catalog in memory, in place of Spotify.

use duckify_domain::testing::{
    fake_playlist, fake_track, FakeCatalog, FakePersonalPlaylists, FakeProfiles,
    FakeRecommendations, FakeTrackSource,
};
use duckify_domain::{Album, AlbumKind, Artist, ArtistProfile, TrackId};
use std::sync::Mutex;
use std::time::Duration;

/// Demo izvor: sinusni tonovi različitih visina, da se čuju prelazi.
pub fn source() -> FakeTrackSource {
    let notes = [261.6, 293.7, 329.6, 349.2, 392.0, 440.0];
    notes
        .iter()
        .enumerate()
        .fold(FakeTrackSource::new(), |s, (i, f)| {
            s.with_track(format!("demo{}", i + 1), *f, Duration::from_secs(20))
        })
}

pub fn catalog() -> FakeCatalog {
    let names = ["Do", "Re", "Mi", "Fa", "Sol", "La"];
    let tracks = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let album = if i < 3 {
                "Demo album A"
            } else {
                "Demo album B"
            };
            let mut t = fake_track(
                &format!("demo{}", i + 1),
                &format!("{n} tone"),
                "Duck",
                album,
            );
            t.duration = Duration::from_secs(20);
            t.track_number = (i % 3 + 1) as u32;
            t.added_at = Some(format!("2026-0{}-01T00:00:00Z", (i * 5) % 6 + 1));
            t
        })
        .collect();
    let mut c = FakeCatalog::with_tracks(tracks);
    c.artists = vec![Artist {
        id: "Duck".into(),
        name: "Duck".into(),
        images: vec![],
        genres: vec![],
    }];
    c.albums = ["Demo album A", "Demo album B"]
        .map(|name| Album {
            id: name.into(),
            name: name.into(),
            kind: AlbumKind::Album,
            artists: c.tracks[0].artists.clone(),
            images: vec![],
            release_date: Some("2026".into()),
            total_tracks: 3,
        })
        .into();
    let mut single = c.albums[0].clone();
    single.id = "Demo single".into();
    single.name = "Demo single".into();
    single.kind = AlbumKind::Single;
    c.albums.push(single);
    let mut all = fake_playlist("demo-sve", "All demo tracks");
    all.total_tracks = 6;
    c.add_playlist(
        all,
        (1..=6).map(|i| TrackId::new(format!("demo{i}"))).collect(),
    );
    c
}

pub fn profiles() -> FakeProfiles {
    let similar = ["Goose", "Swan", "Heron", "Mallard", "Pelican"].map(|name| Artist {
        id: name.into(),
        name: name.into(),
        images: vec![],
        genres: vec![],
    });
    let biography = "Duck plays sine waves and nothing else. ".repeat(20);
    let profile = ArtistProfile {
        biography: Some(format!("{biography}\nEvery tone lasts twenty seconds.")),
        similar: similar.into(),
    };
    FakeProfiles {
        profile: Mutex::new(Some(profile)),
    }
}

pub fn mixes() -> FakePersonalPlaylists {
    let mixes = ["Daily Mix 1", "Daily Mix 2", "Discover Weekly", "Duck Mix"];
    FakePersonalPlaylists {
        playlists: mixes
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mut p = fake_playlist(&format!("demo-mix{i}"), name);
                p.description = Some("Duck, Goose and more".into());
                p
            })
            .collect(),
        releases: catalog().albums,
        songs: catalog().tracks,
    }
}

/// Songs for smart shuffle that are not in the demo playlist.
pub fn recommendations() -> FakeRecommendations {
    let tracks = ["Ti", "High Do"].iter().enumerate().map(|(i, n)| {
        let mut t = fake_track(
            &format!("extra{}", i + 1),
            &format!("{n} tone"),
            "Goose",
            "Demo album C",
        );
        t.duration = Duration::from_secs(3);
        t
    });
    FakeRecommendations::with_tracks(tracks.collect())
}
