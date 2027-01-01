//! `WebApiCatalog` nad snimljenim JSON odgovorima.

mod common;

use common::*;
use duckify_domain::ports::{
    AlbumReader, ArtistReader, CatalogSearch, Collection, PlayHistory, PlayedFrom, PlaylistReader,
    PlaylistWriter, ReleaseKind, SavedTracks, TopItems, TrackReader,
};
use duckify_domain::{
    AlbumId, AlbumKind, ArtistId, CatalogError, PageReq, PlaylistDetails, PlaylistId, SearchKinds,
    TrackId,
};
use duckify_webapi::{Body, Method, WebApiCatalog};
use std::time::Duration;

#[tokio::test]
async fn search_maps_all_kinds_and_clamps_limit() {
    let http = FakeHttp::default().route(Method::Get, "search", ok(fixture("search.json")));
    let api = catalog(&http);

    let r = api
        .search("daft punk & co", SearchKinds::ALL, PageReq::first(50))
        .await
        .unwrap();

    let req = &http.requests()[0];
    let q = query_of(req);
    assert_eq!(q["q"], "daft punk & co");
    assert_eq!(q["type"], "track,album,artist,playlist,show");
    assert_eq!(
        q["limit"], "10",
        "Spotify od feb 2026 dozvoljava najviše 10"
    );
    assert_eq!(q["offset"], "0");
    assert_eq!(q["market"], "from_token");

    assert_eq!(r.tracks.total, 800);
    let t = &r.tracks.items[0];
    assert_eq!(t.id, TrackId::new("0DiWol3AO6WpXZgp0goxAV"));
    assert_eq!(t.name, "One More Time");
    assert_eq!(t.duration, Duration::from_millis(320357));
    assert!(t.playable);
    let album = t.album.as_ref().unwrap();
    assert_eq!(album.name, "Discovery");
    assert_eq!(album.images.len(), 3);
    let lucky = &r.tracks.items[1];
    assert_eq!(lucky.artist_names(), "Daft Punk, Pharrell Williams");
    assert!(!lucky.playable, "restrictions/is_playable=false");

    assert_eq!(r.albums.items[0].kind, AlbumKind::Compilation);
    assert_eq!(r.artists.items[0].genres.len(), 3);

    // null plejlista se preskače, a sledeća stranica ne pravi duplikate.
    assert_eq!(r.playlists.items.len(), 1);
    let p = &r.playlists.items[0];
    assert_eq!(p.total_tracks, 54);
    assert!(p.images.is_empty());
    assert_eq!(r.playlists.next(), Some(PageReq::new(2, 2)));
}

#[tokio::test]
async fn search_without_kinds_or_query_does_not_hit_network() {
    let http = FakeHttp::default();
    let api = catalog(&http);
    let none = SearchKinds {
        tracks: false,
        albums: false,
        artists: false,
        playlists: false,
        shows: false,
    };
    let r = api.search("x", none, PageReq::default()).await.unwrap();
    assert!(r.tracks.items.is_empty());
    let r = api
        .search("   ", SearchKinds::ALL, PageReq::default())
        .await
        .unwrap();
    assert!(r.albums.items.is_empty());
    assert_eq!(http.count(), 0);
}

#[tokio::test]
async fn an_impossible_track_id_does_not_fail_the_others() {
    let http = FakeHttp::default().route(Method::Get, "tracks", ok(fixture("several_tracks.json")));
    let api = catalog(&http);
    let ids = ["a", "spotify:local:Artist:Album:Song:200", "b"].map(TrackId::new);

    assert!(TrackReader::tracks(&api, &ids).await.is_ok());
    assert_eq!(query_of(&http.requests()[0])["ids"], "a,b");
}

#[tokio::test]
async fn several_tracks_are_chunked_and_nulls_dropped() {
    let http = FakeHttp::default().route(Method::Get, "tracks", ok(fixture("several_tracks.json")));
    let api = catalog(&http);
    let ids: Vec<TrackId> = (0..60).map(|i| TrackId::new(format!("id{i}"))).collect();

    let tracks = TrackReader::tracks(&api, &ids).await.unwrap();

    let reqs = http.requests();
    assert_eq!(reqs.len(), 2, "najviše 50 ID-jeva po zahtevu");
    assert_eq!(query_of(&reqs[0])["ids"].split(',').count(), 50);
    assert_eq!(query_of(&reqs[1])["ids"].split(',').count(), 10);
    assert_eq!(
        tracks.len(),
        2,
        "po jedna pesma iz svakog odgovora, null izostavljen"
    );

    assert!(TrackReader::tracks(&api, &[]).await.unwrap().is_empty());
    assert_eq!(http.count(), 2);
}

#[tokio::test]
async fn songs_and_episodes_are_asked_for_apart() {
    let episodes = r#"{"episodes":[null,{"id":"e1","name":"Prva","duration_ms":1000,
        "type":"episode","images":[{"url":"https://i.scdn.co/image/e","height":64,"width":64}],
        "show":{"id":"s1","name":"Podkast","images":[]}}]}"#;
    let http = FakeHttp::default()
        .route(Method::Get, "tracks", ok(fixture("several_tracks.json")))
        .route(Method::Get, "episodes", ok(episodes));
    let api = catalog(&http);

    let ids = [TrackId::new("a"), TrackId::episode("e1")];
    let found = TrackReader::tracks(&api, &ids).await.unwrap();
    let episode = found.iter().find(|t| t.id.is_episode()).unwrap();
    assert_eq!(episode.id, ids[1]);
    assert_eq!(episode.album.as_ref().unwrap().images.len(), 1);
    let reqs = http.requests();
    assert_eq!(query_of(&reqs[0])["ids"], "a");
    assert_eq!(query_of(&reqs[1])["ids"], "e1");

    TrackReader::tracks(&api, &ids[1..]).await.unwrap();
    assert_eq!(http.count(), 3, "no empty request for songs");
}

#[tokio::test]
async fn album_and_album_tracks_carry_album_ref() {
    let id = "2noRn2Aes5aoNVsU6iWThc";
    let http = FakeHttp::default()
        .route(
            Method::Get,
            &format!("albums/{id}"),
            ok(fixture("album.json")),
        )
        .route(
            Method::Get,
            &format!("albums/{id}/tracks"),
            ok(fixture("album_tracks.json")),
        );
    let api = catalog(&http);

    let details = api.album(&AlbumId::new(id)).await.unwrap();
    let album = details.album;
    assert_eq!(album.name, "Discovery");
    assert_eq!(album.kind, AlbumKind::Album);
    assert_eq!(album.release_date.as_deref(), Some("2001-03-12"));
    assert_eq!(album.total_tracks, 14);
    let first = &details.tracks;
    assert_eq!(first.items[0].album, Some(album.to_ref()));
    assert_eq!(first.next(), Some(PageReq::new(1, 50)));
    assert_eq!(http.count(), 1, "album i pesme stižu jednim zahtevom");

    let page = api
        .album_tracks(&album.to_ref(), PageReq::first(2))
        .await
        .unwrap();
    assert_eq!(http.count(), 2);
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.total, 14);
    assert_eq!(page.next(), Some(PageReq::new(2, 2)));
    let a = page.items[1].album.as_ref().unwrap();
    assert_eq!(a.id, AlbumId::new(id));
    assert_eq!(a.images.len(), 2, "omot dolazi iz albuma");
}

#[tokio::test]
async fn artist_top_tracks_use_search_and_filter_by_artist() {
    let id = "4tZwfgrHOc3mvqYlEYSvVi";
    let http = FakeHttp::default()
        .route(
            Method::Get,
            &format!("artists/{id}"),
            ok(fixture("artist.json")),
        )
        .route(Method::Get, "search", ok(fixture("artist_top_search.json")))
        .route(
            Method::Get,
            &format!("artists/{id}/albums"),
            ok(fixture("artist_albums.json")),
        );
    let api = catalog(&http);

    let artist = api.artist(&ArtistId::new(id)).await.unwrap();
    assert_eq!(artist.name, "Daft Punk");

    let top = api.top_tracks(&artist, PageReq::first(50)).await.unwrap();
    assert_eq!(
        top.items.len(),
        1,
        "cover verzija drugog izvođača se izbacuje"
    );
    assert_eq!(top.items[0].name, "One More Time");
    assert_eq!(
        top.next,
        Some(PageReq::new(10, 10)),
        "broji i izbačene pesme"
    );
    assert_eq!(http.count(), 2, "izvođač se ne čita ponovo");
    let search = http
        .requests()
        .into_iter()
        .find(|r| path_of(r) == "search")
        .unwrap();
    assert_eq!(query_of(&search)["q"], "artist:\"Daft Punk\"");
    assert_eq!(query_of(&search)["type"], "track");

    let albums = api
        .artist_albums(&ArtistId::new(id), ReleaseKind::Albums, PageReq::first(50))
        .await
        .unwrap();
    assert_eq!(albums.items[1].kind, AlbumKind::Single);
    assert_eq!(albums.total, 30);
    let req = http.requests().pop().unwrap();
    assert_eq!(query_of(&req)["include_groups"], "album,compilation");
    assert_eq!(query_of(&req)["limit"], "10", "Spotify odbija više od 10");

    api.artist_albums(&ArtistId::new(id), ReleaseKind::Singles, PageReq::first(10))
        .await
        .unwrap();
    let req = http.requests().pop().unwrap();
    assert_eq!(query_of(&req)["include_groups"], "single");
}

#[tokio::test]
async fn playlists_read_new_and_legacy_shapes() {
    let id = "3cEYpjA9oz9GiPac4AsH4n";
    let http = FakeHttp::default()
        .route(
            Method::Get,
            "me/playlists",
            ok(fixture("my_playlists.json")),
        )
        .route(
            Method::Get,
            &format!("playlists/{id}"),
            ok(fixture("playlist.json")),
        )
        .route(
            Method::Get,
            &format!("playlists/{id}/items"),
            ok(fixture("playlist_items.json")),
        );
    let api = catalog(&http);

    let mine = api.my_playlists(PageReq::default()).await.unwrap();
    assert_eq!(mine.items[0].total_tracks, 42, "novo polje items.total");
    assert!(mine.items[0].collaborative);
    assert_eq!(mine.items[0].description, None, "prazan opis je None");
    assert_eq!(mine.items[1].total_tracks, 7, "staro polje tracks.total");

    let p = api.playlist(&PlaylistId::new(id)).await.unwrap();
    assert_eq!(p.name, "Vožnja");
    assert_eq!(p.snapshot_id.as_deref(), Some("MTYsMDAwMDAwMDA="));

    let page = PlaylistReader::tracks(&api, &PlaylistId::new(id), PageReq::first(5))
        .await
        .unwrap();
    let req = http.requests().pop().unwrap();
    assert_eq!(query_of(&req)["limit"], "5");
    // item, staro track, lokalni fajl, epizoda; null se preskače.
    assert_eq!(page.items.len(), 4);
    let added = page.items[0].added_at.as_deref();
    assert_eq!(added, Some("2026-03-01T10:00:00Z"));
    assert_eq!(
        page.items[0].name, "One More Time",
        "item ima prednost nad track"
    );
    assert_eq!(page.items[1].name, "Wake Me Up");
    let local = &page.items[2];
    assert!(!local.playable);
    assert!(local.id.as_str().starts_with("spotify:local:"));
    let episode = &page.items[3];
    assert_eq!(episode.id, TrackId::episode("512ojhOuo1ktJprKbVcKyQ"));
    let show = episode.album.as_ref().unwrap();
    assert_eq!(show.id, AlbumId::show("38bS44xjbVVZ3No3ByF1dJ"));
    assert_eq!(show.images.len(), 1, "the podcast's picture stands in");
    assert_eq!(episode.artists[0].name, "Neki podkast");
    assert_eq!(query_of(&req)["additional_types"], "track,episode");
    assert_eq!(
        page.next(),
        Some(PageReq::new(5, 5)),
        "bez duplikata posle preskakanja"
    );
}

#[tokio::test]
async fn playlist_writes_are_chunked_with_correct_bodies() {
    let id = "3cEYpjA9oz9GiPac4AsH4n";
    let path = format!("playlists/{id}/items");
    let http = FakeHttp::default()
        .route(Method::Post, &path, status(201, r#"{"snapshot_id":"x"}"#))
        .route(Method::Delete, &path, ok(r#"{"snapshot_id":"y"}"#));
    let api = catalog(&http);
    let ids: Vec<TrackId> = (0..150).map(|i| TrackId::new(format!("t{i}"))).collect();

    api.add(&PlaylistId::new(id), &ids).await.unwrap();
    api.remove(&PlaylistId::new(id), &ids[..2]).await.unwrap();

    let reqs = http.requests();
    assert_eq!(reqs.len(), 3, "100 + 50 dodavanja, 1 brisanje");
    let first: serde_json::Value =
        serde_json::from_str(reqs[0].body.as_ref().unwrap().text()).unwrap();
    assert_eq!(first["uris"].as_array().unwrap().len(), 100);
    assert_eq!(first["uris"][0], "spotify:track:t0");
    let del: serde_json::Value =
        serde_json::from_str(reqs[2].body.as_ref().unwrap().text()).unwrap();
    assert_eq!(
        del,
        serde_json::json!({"items": [{"uri": "spotify:track:t0"}, {"uri": "spotify:track:t1"}]})
    );

    api.insert(&PlaylistId::new(id), 7, &ids).await.unwrap();
    let reqs = http.requests();
    let body = |i: usize| -> serde_json::Value {
        serde_json::from_str(reqs[i].body.as_ref().unwrap().text()).unwrap()
    };
    assert_eq!(body(3)["position"], 7);
    assert_eq!(body(3)["uris"][0], "spotify:track:t0");
    assert_eq!(body(4)["position"], 107);
    assert_eq!(body(4)["uris"][0], "spotify:track:t100");
}

#[tokio::test]
async fn details_and_cover_of_a_playlist_are_changed() {
    let id = PlaylistId::new("3cEYpjA9oz9GiPac4AsH4n");
    let path = format!("playlists/{id}");
    let images = format!("{path}/images");
    let http = FakeHttp::default()
        .route(Method::Put, &path, ok(""))
        .route(Method::Put, &images, ok(""))
        .route(Method::Get, &images, ok(r#"[{"url":"u","width":null}]"#));
    let api = catalog(&http);
    let mut details = PlaylistDetails {
        name: Some("Ime".into()),
        description: Some("R&B".into()),
        public: Some(false),
    };
    api.change_details(&id, &details).await.unwrap();
    details.description = Some(String::new());
    api.change_details(&id, &details).await.unwrap();
    api.set_cover(&id, &[0xff, 0xd8, 0xff]).await.unwrap();
    assert_eq!(api.cover(&id).await.unwrap()[0].url, "u");

    let reqs = http.requests();
    let body = |i: usize| -> serde_json::Value {
        serde_json::from_str(reqs[i].body.as_ref().unwrap().text()).unwrap()
    };
    let all = serde_json::json!({ "name": "Ime", "description": "R&B", "public": false });
    assert_eq!(body(0), all);
    assert_eq!(
        body(1),
        serde_json::json!({ "name": "Ime", "public": false })
    );
    assert_eq!(body(2), serde_json::json!({ "description": " " }));
    assert_eq!(reqs[3].body, Some(Body::Jpeg("/9j/".into())));
}

#[tokio::test]
async fn a_description_is_read_as_plain_text() {
    let id = PlaylistId::new("3cEYpjA9oz9GiPac4AsH4n");
    let path = format!("playlists/{id}");
    let read = |description: &str| {
        let body = serde_json::json!({
            "id": id.as_str(), "name": "n", "owner": { "id": "me" },
            "public": true, "description": description
        });
        let http = FakeHttp::default().route(Method::Get, &path, ok(body.to_string()));
        let id = id.clone();
        async move { catalog(&http).playlist(&id).await.unwrap() }
    };
    let p = read("R&amp;B &#x27;90").await;
    assert_eq!(p.description.as_deref(), Some("R&B '90"));
    assert_eq!(p.public, Some(true));
    assert_eq!(read(" ").await.description, None);
}

#[tokio::test]
async fn playlist_is_renamed_and_reordered() {
    let id = PlaylistId::new("3cEYpjA9oz9GiPac4AsH4n");
    let path = format!("playlists/{id}");
    let items = format!("{path}/items");
    let http = FakeHttp::default()
        .route(Method::Put, &path, ok(""))
        .route(Method::Get, &path, ok(r#"{"snapshot_id":"s1"}"#))
        .route(Method::Get, &items, ok(fixture("playlist_items.json")))
        .route(Method::Put, &items, ok(r#"{"snapshot_id":"s2"}"#));
    let api = catalog(&http);

    let name = PlaylistDetails {
        name: Some("Novo \"ime\"".into()),
        ..Default::default()
    };
    api.change_details(&id, &name).await.unwrap();
    assert_eq!(api.snapshot(&id).await.unwrap().as_deref(), Some("s1"));
    let places = api.places(&id, 40, 5).await.unwrap();
    let new = api.reorder(&id, 7, 3, Some("s1")).await.unwrap();
    assert_eq!(new.as_deref(), Some("s2"));

    let reqs = http.requests();
    let body = |i: usize| -> serde_json::Value {
        serde_json::from_str(reqs[i].body.as_ref().unwrap().text()).unwrap()
    };
    assert_eq!(body(0), serde_json::json!({ "name": "Novo \"ime\"" }));
    assert_eq!(query_of(&reqs[1])["fields"], "snapshot_id");
    let query = query_of(&reqs[2]);
    assert_eq!((&*query["offset"], &*query["limit"]), ("40", "5"));
    assert_eq!(places.len(), 5, "every item keeps its place");
    assert_eq!(places.iter().flatten().count(), 4, "all but the null");
    let expected = serde_json::json!({
        "range_start": 7, "insert_before": 3, "range_length": 1, "snapshot_id": "s1"
    });
    assert_eq!(body(3), expected);
}

#[tokio::test]
async fn saved_tracks_use_library_endpoints() {
    let http = FakeHttp::default()
        .route(Method::Get, "me/tracks", ok(fixture("saved_tracks.json")))
        .route(Method::Put, "me/library", ok(""))
        .route(Method::Delete, "me/library", ok(""))
        .route(Method::Get, "me/library/contains", ok("[true,false]"));
    let api = catalog(&http);

    let saved = api.saved(PageReq::first(1)).await.unwrap();
    assert_eq!(saved.items[0].name, "Get Lucky");
    let added = saved.items[0].added_at.as_deref();
    assert_eq!(added, Some("2026-12-01T19:00:00Z"));
    assert_eq!(saved.total, 321);

    let ids: Vec<TrackId> = (0..45).map(|i| TrackId::new(format!("t{i}"))).collect();
    api.save(&ids).await.unwrap();
    api.unsave(&ids[..1]).await.unwrap();
    let reqs = http.requests();
    assert_eq!(reqs.len(), 4, "1 čitanje, 40 + 5 čuvanja, 1 brisanje");
    let uris = query_of(&reqs[1])["uris"].clone();
    assert_eq!(uris.split(',').count(), 40);
    assert!(uris.starts_with("spotify:track:t0,spotify:track:t1"));
    assert_eq!(reqs[3].method, Method::Delete);

    let c = api
        .contains(&[TrackId::new("a"), TrackId::new("b")])
        .await
        .unwrap();
    assert_eq!(c, vec![true, false]);
}

#[tokio::test]
async fn unfollow_removes_the_playlist_from_the_library() {
    let http = FakeHttp::default().route(Method::Delete, "me/library", ok(""));
    let api = catalog(&http);
    let id = "3cEYpjA9oz9GiPac4AsH4n";
    api.unfollow(&PlaylistId::new(id)).await.unwrap();
    let reqs = http.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, Method::Delete);
    assert_eq!(query_of(&reqs[0])["uris"], format!("spotify:playlist:{id}"));
    assert!(api.unfollow(&PlaylistId::new("../me")).await.is_err());
}

#[tokio::test]
async fn active_device_is_controlled() {
    use duckify_domain::ports::{ConnectCommand as C, ConnectDevices};
    use Method::{Post, Put};
    let calls = [
        (C::Play, Put, "play", None),
        (C::Pause, Put, "pause", None),
        (C::Next, Post, "next", None),
        (C::Previous, Post, "previous", None),
        (
            C::Seek(std::time::Duration::from_millis(1500)),
            Put,
            "seek",
            Some(("position_ms", "1500")),
        ),
        (
            C::SetVolume(0.505),
            Put,
            "volume",
            Some(("volume_percent", "51")),
        ),
        (C::PlayTracks(vec![TrackId::new("a")]), Put, "play", None),
        (
            C::Enqueue(TrackId::new("a")),
            Post,
            "queue",
            Some(("uri", "spotify:track:a")),
        ),
    ];
    for (command, method, path, query) in calls {
        let http = FakeHttp::default().route(method, &format!("me/player/{path}"), ok(""));
        catalog(&http).control(&command).await.unwrap();
        let reqs = http.requests();
        assert_eq!(reqs.len(), 1);
        if let Some((key, value)) = query {
            assert_eq!(query_of(&reqs[0])[key], value);
        }
        if matches!(command, C::PlayTracks(_)) {
            assert_eq!(
                reqs[0].body.as_ref().map(Body::text),
                Some(r#"{"uris":["spotify:track:a"]}"#)
            );
        }
    }
}

#[tokio::test]
async fn queue_goes_along_to_another_device() {
    use duckify_domain::ports::ConnectDevices;
    let http = FakeHttp::default().route(Method::Put, "me/player/play", ok(""));
    let tracks = [TrackId::new("a"), TrackId::new("b")];
    let at = std::time::Duration::from_secs(2);
    catalog(&http).play_on("phone", &tracks, at).await.unwrap();
    let reqs = http.requests();
    assert_eq!(query_of(&reqs[0])["device_id"], "phone");
    let body: serde_json::Value =
        serde_json::from_str(reqs[0].body.as_ref().unwrap().text()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"uris": ["spotify:track:a", "spotify:track:b"], "position_ms": 2000})
    );
}

#[tokio::test]
async fn contains_rejects_wrong_length() {
    let http = FakeHttp::default().route(Method::Get, "me/library/contains", ok("[true]"));
    let api = catalog(&http);
    let r = api.contains(&[TrackId::new("a"), TrackId::new("b")]).await;
    assert!(matches!(r, Err(CatalogError::Decode(_))));
}

#[tokio::test]
async fn http_errors_map_to_domain() {
    let http = FakeHttp::default()
        .route(
            Method::Get,
            "albums/missing",
            status(404, r#"{"error":{"status":404,"message":"Not found"}}"#),
        )
        .route(Method::Get, "me/playlists", status(401, ""))
        .route(Method::Get, "me/tracks", ok("{ ovo nije json"));
    let api = catalog(&http);

    assert_eq!(
        api.album(&AlbumId::new("missing")).await,
        Err(CatalogError::NotFound)
    );
    assert_eq!(
        api.my_playlists(PageReq::default()).await,
        Err(CatalogError::Unauthorized)
    );
    assert!(matches!(
        api.saved(PageReq::default()).await,
        Err(CatalogError::Decode(_))
    ));
}

#[tokio::test]
async fn bad_ids_and_auth_failures_never_reach_network() {
    let http = FakeHttp::default();
    let api = catalog(&http);
    assert_eq!(
        api.album(&AlbumId::new("../me")).await,
        Err(CatalogError::NotFound)
    );

    let api = WebApiCatalog::with_transport(FakeAuth { fail: true }, http.clone());
    assert_eq!(
        api.my_playlists(PageReq::default()).await,
        Err(CatalogError::Unauthorized)
    );
    assert_eq!(http.count(), 0);
}

#[tokio::test]
async fn top_artists_of_the_user() {
    let body = format!(
        r#"{{"items": [{}], "limit": 20, "offset": 0, "total": 1}}"#,
        fixture("artist.json")
    );
    let http = FakeHttp::default().route(Method::Get, "me/top/artists", ok(body));
    let api = catalog(&http);
    let page = api.my_top_artists(PageReq::first(20)).await.unwrap();
    assert_eq!(page.items[0].name, "Daft Punk");
    let q = query_of(&http.requests()[0]);
    assert_eq!((&*q["limit"], &*q["time_range"]), ("20", "medium_term"));
}

#[tokio::test]
async fn most_played_songs_of_the_user() {
    let body = r#"{"items": [{"id": "s1", "name": "One", "duration_ms": 1000,
        "artists": [{"id": "a1", "name": "A"}],
        "album": {"id": "al1", "name": "Al", "images": []}}],
        "limit": 20, "offset": 0, "total": 1}"#;
    let http = FakeHttp::default().route(Method::Get, "me/top/tracks", ok(body));
    let api = catalog(&http);
    let page = api.my_top_songs(PageReq::first(20)).await.unwrap();
    assert_eq!(page.items[0].name, "One");
    let q = query_of(&http.requests()[0]);
    assert_eq!((&*q["limit"], &*q["time_range"]), ("20", "short_term"));
}

#[tokio::test]
async fn lately_heard_songs_say_what_they_were_played_from() {
    let item = |id: &str, context: &str| {
        format!(
            r#"{{"track": {{"id": "{id}", "name": "S", "duration_ms": 1000, "artists": []}},
            "played_at": "2026-12-31T20:42:17.016Z", "context": {context}}}"#
        )
    };
    let from = |uri: &str| format!(r#"{{"type": "x", "uri": "{uri}"}}"#);
    let items = [
        item("s1", &from("spotify:playlist:p1")),
        item("s2", &from("spotify:user:me:playlist:p2")),
        item("s3", &from("spotify:album:al1")),
        item("s4", &from("spotify:artist:ar1")),
        item("s5", &from("spotify:user:me:collection")),
        item("s6", &from("spotify:station:x")),
        item("s7", "null"),
    ];
    let body: &'static str = format!(r#"{{"items": [{}]}}"#, items.join(",")).leak();
    let http = FakeHttp::default().route(Method::Get, "me/player/recently-played", ok(body));
    let heard = catalog(&http).heard_lately().await.unwrap();
    assert_eq!(heard[0].track.as_str(), "s1");
    assert_eq!(heard[0].played_at, "2026-12-31T20:42:17.016Z");
    let from: Vec<_> = heard.into_iter().map(|h| h.from).collect();
    let expected = [
        Some(PlayedFrom::Playlist("p1".into())),
        Some(PlayedFrom::Playlist("p2".into())),
        Some(PlayedFrom::Album("al1".into())),
        Some(PlayedFrom::Artist("ar1".into())),
        Some(PlayedFrom::SavedTracks),
        None,
        None,
    ];
    assert_eq!(from, expected);
}

#[tokio::test]
async fn albums_and_artists_go_through_the_library_endpoint() {
    let http = FakeHttp::default()
        .route(Method::Put, "me/library", ok(""))
        .route(Method::Delete, "me/library", ok(""));
    let api = catalog(&http);
    api.set_album_saved(&AlbumId::new("al1"), true)
        .await
        .unwrap();
    api.set_followed(&ArtistId::new("ar1"), true).await.unwrap();
    api.set_followed(&ArtistId::new("ar1"), false)
        .await
        .unwrap();
    let sent: Vec<_> = http
        .requests()
        .iter()
        .map(|r| (r.method, query_of(r)["uris"].clone()))
        .collect();
    let artist = "spotify:artist:ar1".to_string();
    assert_eq!(
        sent,
        [
            (Method::Put, "spotify:album:al1".to_string()),
            (Method::Put, artist.clone()),
            (Method::Delete, artist),
        ]
    );
    assert!(api
        .set_album_saved(&AlbumId::new("../me"), true)
        .await
        .is_err());
}

#[tokio::test]
async fn a_podcast_is_an_album_of_episodes() {
    let episode = r#"{"id":"e1","name":"Prva","duration_ms":1000,"type":"episode",
        "release_date":"2026-12-01","images":[]}"#;
    let show = r#"{"id":"s1","name":"Podkast","publisher":"Radio","total_episodes":70,
        "images":[{"url":"https://i.scdn.co/image/s","height":64,"width":64}]"#;
    let page = format!(r#"{{"items":[{episode},null],"offset":0,"limit":50,"total":70}}"#);
    let http = FakeHttp::default()
        .route(
            Method::Get,
            "shows/s1",
            ok(format!(r#"{show},"episodes":{page}}}"#)),
        )
        .route(Method::Get, "shows/s2", ok(format!("{show}}}")))
        .route(Method::Get, "shows/s1/episodes", ok(&page))
        .route(
            Method::Get,
            "me/shows",
            ok(format!(r#"{{"items":[{{"show":{show}}}}}],"total":1}}"#)),
        )
        .route(Method::Put, "me/library", ok(""));
    let api = catalog(&http);

    let id = AlbumId::show("s1");
    let found = api.album(&id).await.unwrap();
    assert_eq!((&found.album.id, found.album.kind), (&id, AlbumKind::Show));
    assert_eq!(found.album.artists[0].name, "Radio");
    let first = &found.tracks.items[0];
    assert_eq!(first.id, TrackId::episode("e1"));
    assert_eq!(first.added_at.as_deref(), Some("2026-12-01"));
    assert_eq!(first.album, Some(found.album.to_ref()));
    assert_eq!(found.tracks.next(), Some(PageReq::new(2, 50)));

    // Without episodes in the answer they are asked for.
    let other = api.album(&AlbumId::show("s2")).await.unwrap();
    assert_eq!(other.tracks.items.len(), 1);
    assert_eq!(http.count(), 3);

    let followed = api.saved_shows(PageReq::first(50)).await.unwrap();
    assert_eq!(followed.items[0].id, id);
    api.set_album_saved(&id, true).await.unwrap();
    let last = http.requests().pop().unwrap();
    assert_eq!(query_of(&last)["uris"], "spotify:show:s1");
}

#[tokio::test]
async fn saved_albums_are_unwrapped() {
    let body = format!(
        r#"{{"items": [{{"added_at": "2026-01-01T00:00:00Z", "album": {}}}],
            "limit": 50, "offset": 0, "total": 1}}"#,
        fixture("album.json")
    );
    let http = FakeHttp::default().route(Method::Get, "me/albums", ok(body));
    let api = catalog(&http);
    let page = api.saved_albums(PageReq::first(50)).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert!(!page.items[0].name.is_empty() && page.next().is_none());
}

#[tokio::test]
async fn followed_artists_continue_after_the_last_one() {
    let body = format!(
        r#"{{"artists": {{"items": [{}], "limit": 50, "total": 60,
            "next": "x", "cursors": {{"after": "ar9"}}}}}}"#,
        fixture("artist.json")
    );
    let http = FakeHttp::default().route(Method::Get, "me/following", ok(body));
    let api = catalog(&http);
    let page = api.followed_artists(None).await.unwrap();
    assert_eq!((page.items.len(), page.total), (1, 60));
    let next = page.next.unwrap();
    assert_eq!(next, ArtistId::new("ar9"));
    api.followed_artists(Some(&next)).await.unwrap();
    let reqs = http.requests();
    let (first, second) = (query_of(&reqs[0]), query_of(&reqs[1]));
    assert_eq!((&*first["type"], &*first["limit"]), ("artist", "50"));
    assert!(!first.contains_key("after"));
    assert_eq!(second["after"], "ar9");
    // The last page has no cursor.
    let http = FakeHttp::default().route(
        Method::Get,
        "me/following",
        ok(r#"{"artists": {"items": [], "total": 0, "cursors": {"after": null}}}"#),
    );
    let page = catalog(&http).followed_artists(None).await.unwrap();
    assert!(page.items.is_empty() && page.next.is_none());
}

#[tokio::test]
async fn one_copy_is_removed_by_its_place() {
    let id = PlaylistId::new("3cEYpjA9oz9GiPac4AsH4n");
    let items = format!("playlists/{id}/items");
    let http = FakeHttp::default().route(Method::Delete, &items, ok(r#"{"snapshot_id":"s2"}"#));
    let new = catalog(&http).remove_places(&id, &[4, 9], "s1").await;
    assert_eq!(new.unwrap().as_deref(), Some("s2"));
    let body = http.requests()[0].body.clone().unwrap().text().to_owned();
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    // No URI: with one Spotify would remove every copy.
    let expected = serde_json::json!({ "positions": [4, 9], "snapshot_id": "s1" });
    assert_eq!(body, expected);
}

#[tokio::test]
async fn playback_and_queue_of_the_active_device() {
    use duckify_domain::ports::ConnectDevices;
    let http = FakeHttp::default()
        .route(
            Method::Get,
            "me/player/queue",
            ok(
                r#"{"currently_playing":{"uri":"spotify:track:a","duration_ms":1000},
                "queue":[{"uri":"spotify:track:b"},{"uri":"spotify:local:x"},
                    {"uri":"spotify:episode:e","type":"episode"}]}"#,
            ),
        )
        .route(
            Method::Get,
            "me/player",
            ok(
                r#"{"device":{"id":"phone","is_active":true},"is_playing":true,
                "progress_ms":500,"item":{"uri":"spotify:track:a","duration_ms":1000}}"#,
            ),
        );
    let api = catalog(&http);
    let p = api.playback().await.unwrap().unwrap();
    assert_eq!(
        (p.device.as_deref(), p.track.as_str()),
        (Some("phone"), "a")
    );
    assert!(p.playing && p.position.as_millis() == 500);
    let (current, next) = api.device_queue().await.unwrap().unwrap();
    assert_eq!(current.as_str(), "a");
    assert_eq!(next, [TrackId::new("b"), TrackId::episode("e")]);

    // No active device: 204 without a body.
    let http = FakeHttp::default().route(Method::Get, "me/player", ok(""));
    assert_eq!(catalog(&http).playback().await.unwrap(), None);
}
