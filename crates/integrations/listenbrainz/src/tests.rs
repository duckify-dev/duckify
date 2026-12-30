use super::*;
use duckify_domain::StorageError;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
struct Secrets(Mutex<HashMap<String, String>>);

impl SecretStore for Secrets {
    fn get(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(lock(&self.0).get(key).cloned())
    }
    fn set(&self, key: &str, secret: &str) -> Result<(), StorageError> {
        lock(&self.0).insert(key.into(), secret.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), StorageError> {
        lock(&self.0).remove(key);
        Ok(())
    }
}

#[derive(Clone)]
struct Call {
    path: String,
    token: String,
    body: Value,
}

impl Call {
    fn titles(&self) -> Vec<&str> {
        let listens = self.body["payload"].as_array().unwrap();
        listens
            .iter()
            .filter_map(|l| l["track_metadata"]["track_name"].as_str())
            .collect()
    }
}

/// A status and a body.
type Answer = (u16, &'static str);

/// Stands in for ListenBrainz: remembers the calls, and gives the planned answers first.
/// A call is known by its `listen_type`, or by "token".
#[derive(Clone, Default)]
struct Server {
    calls: Arc<Mutex<Vec<(String, Call)>>>,
    planned: Arc<Mutex<VecDeque<(&'static str, Answer)>>>,
}

impl Server {
    async fn start(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let this = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                this.answer(stream).await;
            }
        });
        url
    }

    async fn answer(&self, mut stream: TcpStream) {
        let mut request = Vec::new();
        let (head, body) = loop {
            let mut buf = [0; 8192];
            let n = stream.read(&mut buf).await.unwrap();
            request.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&request);
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length = header(head, "content-length").map_or(0, |l| l.parse().unwrap());
                if body.len() == length {
                    break (head.to_owned(), body.to_owned());
                }
            }
        };
        let call = Call {
            path: head.split(' ').nth(1).unwrap().to_owned(),
            token: header(&head, "authorization").unwrap(),
            body: serde_json::from_str(&body).unwrap_or_default(),
        };
        let kind = call.body["listen_type"].as_str().unwrap_or("token");
        let kind = kind.to_owned();
        lock(&self.calls).push((kind.clone(), call));
        let planned = {
            let mut planned = lock(&self.planned);
            let at = planned.iter().position(|(k, _)| *k == kind);
            at.and_then(|i| planned.remove(i))
        };
        let (status, answer) = planned.map(|(_, a)| a).unwrap_or(match kind.as_str() {
            "token" => (200, r#"{"code":200,"valid":true,"user_name":"nikola"}"#),
            _ => (200, r#"{"status":"ok"}"#),
        });
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }

    fn plan(&self, kind: &'static str, answer: Answer) {
        lock(&self.planned).push_back((kind, answer));
    }

    fn calls(&self, kind: &str) -> Vec<Call> {
        let calls = lock(&self.calls);
        let of_kind = calls.iter().filter(|(k, _)| k == kind);
        of_kind.map(|(_, c)| c.clone()).collect()
    }

    /// Calls that report plays, one or more.
    fn sent(&self) -> Vec<Call> {
        let calls = lock(&self.calls);
        let plays = calls.iter().filter(|(k, _)| k == "single" || k == "import");
        plays.map(|(_, c)| c.clone()).collect()
    }
}

fn header(head: &str, name: &str) -> Option<String> {
    let mut headers = head.lines().filter_map(|l| l.split_once(": "));
    let found = headers.find(|(n, _)| n.eq_ignore_ascii_case(name));
    found.map(|(_, value)| value.to_owned())
}

struct Rig {
    server: Server,
    url: String,
    secrets: Arc<Secrets>,
    dir: tempfile::TempDir,
}

impl Rig {
    async fn new() -> Self {
        let server = Server::default();
        Self {
            url: server.start().await,
            server,
            secrets: Arc::default(),
            dir: tempfile::tempdir().unwrap(),
        }
    }

    /// As after a sign-in in an earlier run.
    async fn signed_in() -> Self {
        let rig = Self::new().await;
        let account = format!(r#"{{"user":"nikola","token":"{TOKEN}"}}"#);
        rig.secrets.set(ACCOUNT_KEY, &account).unwrap();
        rig
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("listenbrainz.json")
    }

    fn run(&self) -> ListenBrainz {
        let config = Config {
            proxy: None,
            unsent: self.file(),
        };
        let secrets = self.secrets.clone();
        ListenBrainz::with_url(config, secrets, Handle::current(), self.url.clone())
    }
}

/// Waits for something that happens in another task.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

fn connected(unsent: usize) -> Status {
    Status::Connected {
        user: "nikola".into(),
        unsent,
    }
}

fn play(title: &str, at: u64) -> Report {
    Report::Listened(Play {
        song: Song {
            id: "id".into(),
            artist: "Đorđe & Co".into(),
            title: title.into(),
            album: None,
            seconds: 200,
            number: 3,
        },
        at,
    })
}

const TOKEN: &str = "0a1b2c3d-0000-4000-8000-00000000000f";
const OFFLINE: Answer = (503, "<html>");
const BAD_TOKEN: Answer = (
    401,
    r#"{"code":401,"error":"Invalid authorization token."}"#,
);

#[tokio::test]
async fn connects_with_the_token() {
    let rig = Rig::new().await;
    let l = rig.run();
    assert_eq!(l.status(), Status::Disconnected);
    assert!(l.connect(&format!(" {TOKEN}\n")));
    assert_eq!(l.status(), Status::Connecting);
    until("connected", || l.status() == connected(0)).await;
    let call = &rig.server.calls("token")[0];
    assert_eq!(call.path, "/1/validate-token");
    assert_eq!(call.token, format!("Token {TOKEN}"));
    until("saved", || lock(&rig.secrets.0).len() == 1).await;

    l.disconnect();
    assert_eq!(l.status(), Status::Disconnected);
    until("removed", || lock(&rig.secrets.0).is_empty()).await;
}

#[tokio::test]
async fn what_is_not_a_token_is_sent_nowhere() {
    let rig = Rig::new().await;
    let l = rig.run();
    for text in ["", "my password", "https://listenbrainz.org/profile/", "ž"] {
        assert!(!l.connect(text), "{text}");
    }
    assert_eq!(l.status(), Status::Disconnected);
    assert!(rig.server.calls("token").is_empty());
}

#[tokio::test]
async fn cancelling_leaves_nothing_behind() {
    let rig = Rig::new().await;
    let l = rig.run();
    l.connect(TOKEN);
    l.cancel();
    assert_eq!(l.status(), Status::Disconnected);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(l.status(), Status::Disconnected);
    assert!(lock(&rig.secrets.0).is_empty());
}

#[tokio::test]
async fn a_wrong_token_is_told_apart_from_no_network() {
    let rig = Rig::new().await;
    let wrong = r#"{"code":200,"message":"Token invalid.","valid":false}"#;
    rig.server.plan("token", (200, wrong));
    rig.server.plan("token", OFFLINE);
    let l = rig.run();
    l.connect(TOKEN);
    until("refused", || l.status() == Status::WrongToken).await;
    l.connect(TOKEN);
    until("failed", || l.status() == Status::Failed).await;
}

#[tokio::test]
async fn sends_plays_and_what_plays_now() {
    let rig = Rig::signed_in().await;
    let l = rig.run();
    l.connected().await;
    let Report::Listened(p) = play("Čaša", 100) else {
        unreachable!()
    };
    l.report(Report::NowPlaying(p.song.clone()));
    l.report(Report::Listened(p));
    let s = &rig.server;
    until("sent", || s.calls("single").len() == 1).await;
    until("shown", || !s.calls("playing_now").is_empty()).await;
    let call = &s.calls("single")[0];
    assert_eq!(call.path, "/1/submit-listens");
    assert_eq!(call.token, format!("Token {TOKEN}"));
    let page = "https://open.spotify.com/track/id";
    let song = serde_json::json!({
        "artist_name": "Đorđe & Co",
        "track_name": "Čaša",
        "additional_info": {
            "media_player": "Duckify",
            "submission_client": "Duckify",
            "submission_client_version": env!("CARGO_PKG_VERSION"),
            "music_service": "spotify.com",
            "origin_url": page,
            "spotify_id": page,
            "duration_ms": 200_000,
            "tracknumber": 3,
        },
    });
    let listen = serde_json::json!([{ "listened_at": 100, "track_metadata": song }]);
    assert_eq!(call.body["payload"], listen);
    // It has no time.
    let now = serde_json::json!([{ "track_metadata": song }]);
    assert_eq!(s.calls("playing_now")[0].body["payload"], now);
    until("sent", || l.status() == connected(0)).await;
    assert!(!rig.file().exists());
}

#[tokio::test]
async fn plays_wait_for_the_network_also_over_a_restart() {
    let rig = Rig::signed_in().await;
    let s = &rig.server;
    for kind in ["single", "import"] {
        for _ in 0..10 {
            s.plan(kind, OFFLINE);
        }
    }
    let tried = |titles: &[&str]| s.sent().last().is_some_and(|c| c.titles() == titles);
    let l = rig.run();
    l.connected().await;
    l.report(play("a", 1));
    until("tried", || tried(&["a"])).await;
    assert_eq!(l.status(), connected(1));

    // The next song does not wait for the pause to end, and goes after the older one.
    l.report(play("b", 2));
    until("tried", || tried(&["a", "b"])).await;
    assert_eq!(l.status(), connected(2));
    assert!(rig.file().exists());

    lock(&s.planned).clear();
    let again = rig.run();
    again.connected().await;
    until("sent", || again.status() == connected(0)).await;
    assert!(tried(&["a", "b"]));
    assert!(!rig.file().exists());
}

#[tokio::test]
async fn one_bad_play_does_not_stop_the_others() {
    let rig = Rig::signed_in().await;
    let bad = (400, r#"{"code":400,"error":"Invalid listen"}"#);
    let mut unsent = Unsent::load(rig.file());
    unsent.belong_to("nikola");
    for (title, at) in [("bad", 1), ("good", 2)] {
        if let Report::Listened(p) = play(title, at) {
            unsent.add(p);
        }
    }
    rig.server.plan("import", bad);
    rig.server.plan("single", bad);
    let l = rig.run();
    let s = &rig.server;
    until("sent", || s.sent().len() == 3).await;
    until("empty", || l.status() == connected(0)).await;
    assert_eq!(s.sent()[2].titles(), ["good"]);
}

#[tokio::test]
async fn plays_are_kept_until_a_new_token_is_given() {
    let rig = Rig::signed_in().await;
    rig.server.plan("single", BAD_TOKEN);
    let l = rig.run();
    l.connected().await;
    l.report(play("a", 1));
    let user = "nikola".to_owned();
    until("expired", || {
        l.status() == Status::Expired { user: user.clone() }
    })
    .await;
    l.report(play("b", 2));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.server.sent().len(), 1);
    l.connect(TOKEN);
    until("sent", || l.status() == connected(0)).await;
    assert_eq!(rig.server.sent()[1].titles(), ["a", "b"]);
}

#[test]
fn plays_of_another_user_are_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut unsent = Unsent::load(dir.path().join("x.json"));
    unsent.belong_to("a");
    if let Report::Listened(p) = play("a", 1) {
        unsent.add(p);
    }
    let mut again = Unsent::load(dir.path().join("x.json"));
    again.belong_to("a");
    assert_eq!(again.len(), 1);
    again.belong_to("b");
    assert_eq!(again.len(), 0);
}

#[test]
fn episodes_of_podcasts_are_not_songs() {
    let mut track = duckify_domain::testing::fake_track("a", "A", "B", "c");
    assert!(Song::from_track(&track).is_some());
    track.id = duckify_domain::TrackId::episode("a");
    assert_eq!(Song::from_track(&track), None);
}
