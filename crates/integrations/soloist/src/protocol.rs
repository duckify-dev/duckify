//! Soloist's local WebSocket API: our commands to JSON, its events to `RemoteEvent`.
//! <https://developer.spotify.com/documentation/soloist/reference/websocket-api>

use duckify_domain::ports::{RemoteCommand, RemoteEvent, RemoteStatus};
use duckify_domain::{
    connect_percent_from_gain, gain_from_connect_percent, AudioQuality, QualityTier, SourceError,
    TrackId,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn track_uri(id: &TrackId) -> String {
    if id.is_episode() {
        id.to_string()
    } else {
        format!("spotify:track:{id}")
    }
}

/// `None` for what Duckify does not play.
fn track_id(item: &Value) -> Option<TrackId> {
    let uri = item["uri"].as_str()?;
    let song = uri.strip_prefix("spotify:track:").map(TrackId::new);
    song.or_else(|| Some(TrackId::new(uri)).filter(TrackId::is_episode))
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// What the messages of one connection add up to.
#[derive(Default)]
pub(crate) struct Protocol {
    pub(crate) logged_in: bool,
    /// Whether this computer is the account's active device.
    active: Option<bool>,
    /// Commands sent and not answered. Answers carry no ID; they keep the order,
    /// except for `seek`, which is answered once the player has done it.
    waiting: VecDeque<&'static str>,
}

impl Protocol {
    pub(crate) fn encode(&mut self, command: &RemoteCommand) -> Vec<Value> {
        let mut out = Vec::new();
        if matches!(command, RemoteCommand::Play(_) | RemoteCommand::Resume)
            && self.active == Some(false)
        {
            out.push(self.control("activate", json!({})));
        }
        out.push(match command {
            RemoteCommand::Play(id) => self.control("play", json!({ "uri": track_uri(id) })),
            RemoteCommand::Resume => self.control("play", json!({})),
            RemoteCommand::Pause => self.control("pause", json!({})),
            RemoteCommand::Seek(p) => self.control("seek", json!({ "position_ms": millis(*p) })),
            RemoteCommand::SetVolume(v) => {
                self.control("set_volume", json!({ "volume": CURVE.percent(*v) }))
            }
            RemoteCommand::Enqueue(id) => {
                self.control("add_to_queue", json!({ "uri": track_uri(id) }))
            }
            RemoteCommand::SkipNext => self.control("skip_next", json!({})),
        });
        out
    }

    fn control(&mut self, name: &'static str, mut body: Value) -> Value {
        self.waiting.push_back(name);
        body["type"] = "command".into();
        body["command"] = name.into();
        body
    }

    /// `get_state` and the like: answered with their own event, not a result.
    pub(crate) fn query(name: &str) -> Value {
        json!({ "type": "command", "command": name })
    }

    /// Answers to what was sent on the old connection will not come.
    pub(crate) fn reconnected(&mut self) {
        self.waiting.clear();
    }

    pub(crate) fn decode(&mut self, message: &Value, out: &mut Vec<RemoteEvent>) {
        match message["type"].as_str().unwrap_or_default() {
            "auth_state" => {
                self.logged_in = message["logged_in"].as_bool().unwrap_or(false);
                self.activity(message, out);
            }
            "device_changed" => self.activity(message, out),
            "playback_state" => {
                self.activity(message, out);
                if self.other_media(message, out) {
                    return;
                }
                self.playback(out, |out| {
                    track(&message["item"], out);
                    quality(&message["audio_quality"], out);
                    position(&message["position"], out);
                    status(message, out);
                    volume(message, out);
                });
            }
            "track_changed" if self.other_media(message, out) => {}
            "track_changed" => self.playback(out, |out| track(&message["item"], out)),
            "playback_changed" => self.playback(out, |out| status(message, out)),
            "position_sync" => self.playback(out, |out| position(&message["position"], out)),
            "queue_changed" if self.here() => waiting(message, out),
            "volume_changed" => self.playback(out, |out| volume(message, out)),
            "command_result" => {
                let name = message["command"].as_str().unwrap_or_default();
                if let Some(i) = self.waiting.iter().position(|c| *c == name) {
                    self.waiting.remove(i);
                }
                if name == "add_to_queue" {
                    out.push(RemoteEvent::Enqueued);
                }
            }
            "error" => {
                let text = message["message"].as_str().unwrap_or("unknown error");
                let seek = text.contains("seek");
                let failed = self.waiting.iter().position(|c| (*c == "seek") == seek);
                let command = failed
                    .and_then(|i| self.waiting.remove(i))
                    .unwrap_or_default();
                tracing::warn!(command, error = text, "Soloist refused a command");
                match command {
                    "play" | "skip_next" => out.push(RemoteEvent::PlayFailed(
                        if text.contains("authentication") {
                            SourceError::NotAuthenticated
                        } else {
                            SourceError::Other(format!("Soloist: {text}"))
                        },
                    )),
                    "add_to_queue" => out.push(RemoteEvent::EnqueueFailed),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn here(&self) -> bool {
        self.active != Some(false)
    }

    /// Without being active, what Soloist reports describes another device.
    fn playback(&self, out: &mut Vec<RemoteEvent>, read: impl Fn(&mut Vec<RemoteEvent>)) {
        if self.here() {
            return read(out);
        }
        let mut events = Vec::new();
        read(&mut events);
        out.extend(
            events
                .into_iter()
                // The volume is that of the player on this computer.
                .filter(|e| !matches!(e, RemoteEvent::Quality(_) | RemoteEvent::Volume { .. }))
                .map(|e| RemoteEvent::Elsewhere(Box::new(e))),
        );
    }

    /// An advertisement or a local file on another device: nothing Duckify can show.
    fn other_media(&self, message: &Value, out: &mut Vec<RemoteEvent>) -> bool {
        let other = !self.here()
            && message["item"]["uri"].is_string()
            && track_id(&message["item"]).is_none();
        if other {
            let idle = RemoteEvent::Status(RemoteStatus::Idle);
            out.push(RemoteEvent::Elsewhere(Box::new(idle)));
        }
        other
    }

    /// Another device has playback, so its state is worth asking for often.
    pub(crate) fn elsewhere(&self) -> bool {
        self.logged_in && !self.here()
    }

    fn activity(&mut self, message: &Value, out: &mut Vec<RemoteEvent>) {
        let Some(active) = message["is_active"].as_bool() else {
            return;
        };
        // The first report counts too: the phone may play since before the start.
        if self.active != Some(false) && !active {
            out.push(RemoteEvent::Inactive);
        }
        if self.active == Some(false) && active {
            out.push(RemoteEvent::Active);
        }
        self.active = Some(active);
    }
}

fn track(item: &Value, out: &mut Vec<RemoteEvent>) {
    if let Some(id) = track_id(item) {
        out.push(RemoteEvent::Track {
            id,
            duration: item["decorations"]["playback"]["duration_ms"]
                .as_u64()
                .filter(|ms| *ms > 0)
                .map(Duration::from_millis),
        });
    }
}

/// Sent by Soloist 2.1 and later: the tier, and for lossless also the bit depth.
fn quality(q: &Value, out: &mut Vec<RemoteEvent>) {
    let Some(tier) = q["tier"].as_str() else {
        return;
    };
    out.push(RemoteEvent::Quality(match tier {
        "low" => Some(AudioQuality::Tier(QualityTier::Low)),
        "normal" => Some(AudioQuality::Tier(QualityTier::Normal)),
        "high" => Some(AudioQuality::Tier(QualityTier::High)),
        "very_high" => Some(AudioQuality::Tier(QualityTier::VeryHigh)),
        "lossless" => Some(AudioQuality::Lossless {
            bit_depth: q["source_bit_depth"]
                .as_u64()
                .and_then(|b| u8::try_from(b).ok()),
        }),
        _ => None,
    }));
}

/// What was put in the queue, and apart from it the suggestions that come after.
fn waiting(message: &Value, out: &mut Vec<RemoteEvent>) {
    let Some(upcoming) = message["upcoming"].as_array() else {
        return;
    };
    let from = |source: &str| -> Vec<TrackId> {
        upcoming
            .iter()
            .filter(|e| e["source"] == source)
            .filter_map(|e| track_id(&e["item"]))
            .collect()
    };
    let queued = from("queue");
    let mut next = queued.clone();
    next.extend(from("context"));
    out.push(RemoteEvent::Waiting(queued));
    out.push(RemoteEvent::Upcoming(next));
    let suggestions = from("autoplay");
    if !suggestions.is_empty() {
        out.push(RemoteEvent::Suggestions(suggestions));
    }
}

fn status(message: &Value, out: &mut Vec<RemoteEvent>) {
    let status = match message["status"].as_str() {
        Some("playing") => RemoteStatus::Playing,
        Some("paused") => RemoteStatus::Paused,
        Some("buffering") => RemoteStatus::Buffering,
        Some("idle") => RemoteStatus::Idle,
        _ => return,
    };
    out.push(RemoteEvent::Status(status));
}

/// What Soloist makes of its volume percent. Ours is the gain itself, so both ways are
/// converted; sent as it is, most of the slider would play at the wrong level.
/// Spotify's documentation does not give the curves. They are as measured by
/// <https://github.com/crmne/spotifast>.
#[derive(Clone, Copy, Debug)]
enum Curve {
    /// macOS and Windows: half a decibel per percent down to 10 %, then an even fade
    /// to silence.
    Decibels,
    /// Linux: the volume of its PipeWire stream, which is the cube of the percent
    /// (<https://github.com/spotify/soloist/issues/23>). The same as in Connect.
    Cubic,
}

const CURVE: Curve = if cfg!(target_os = "linux") {
    Curve::Cubic
} else {
    Curve::Decibels
};

const FADE_BELOW: f32 = 10.0;

impl Curve {
    fn gain(self, percent: u8) -> f32 {
        let percent = f32::from(percent.min(100));
        let decibels = |p: f32| 10f32.powf((p - 100.0) / 40.0);
        match self {
            Self::Cubic => gain_from_connect_percent(percent as u8),
            Self::Decibels if percent >= FADE_BELOW => decibels(percent),
            Self::Decibels => percent / FADE_BELOW * decibels(FADE_BELOW),
        }
    }

    fn percent(self, gain: f32) -> u8 {
        let gain = gain.clamp(0.0, 1.0);
        let fade = self.gain(FADE_BELOW as u8);
        match self {
            Self::Cubic => connect_percent_from_gain(gain),
            Self::Decibels if gain >= fade => (100.0 + 40.0 * gain.log10()).round() as u8,
            Self::Decibels => (gain / fade * FADE_BELOW).round() as u8,
        }
    }
}

fn volume(message: &Value, out: &mut Vec<RemoteEvent>) {
    if let Some(percent) = message["volume"].as_u64() {
        let percent = percent.min(100) as u8;
        out.push(RemoteEvent::Volume {
            heard: CURVE.gain(percent),
            meant: gain_from_connect_percent(percent),
        });
    }
}

/// The position holds for `timestamp_ms` (wall clock) and moves with `speed`.
fn position(p: &Value, out: &mut Vec<RemoteEvent>) {
    let Some(ms) = p["position_ms"].as_u64() else {
        return;
    };
    let speed = p["speed"].as_f64().unwrap_or(0.0).clamp(0.0, 4.0);
    let since = p["timestamp_ms"].as_u64().filter(|t| *t > 0).map(|t| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, millis);
        now.saturating_sub(t)
    });
    let ms = ms + (since.unwrap_or(0) as f64 * speed) as u64;
    out.push(RemoteEvent::Position(Duration::from_millis(ms)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(p: &mut Protocol, m: Value) -> Vec<RemoteEvent> {
        let mut out = Vec::new();
        p.decode(&m, &mut out);
        out
    }

    #[test]
    fn commands_follow_the_documented_shape() {
        let mut p = Protocol::default();
        assert_eq!(
            p.encode(&RemoteCommand::Play(TrackId::new("abc"))),
            [json!({"type":"command","command":"play","uri":"spotify:track:abc"})]
        );
        assert_eq!(
            p.encode(&RemoteCommand::SetVolume(0.25)),
            [json!({"type":"command","command":"set_volume","volume":CURVE.percent(0.25)})]
        );
        assert_eq!(
            p.encode(&RemoteCommand::Seek(Duration::from_secs(30))),
            [json!({"type":"command","command":"seek","position_ms":30000})]
        );
    }

    #[test]
    fn volume_follows_the_curve_of_soloist() {
        for (percent, db) in [(100, 0.0), (72, -14.0), (40, -30.0), (10, -45.0)] {
            let gain = Curve::Decibels.gain(percent);
            assert!((20.0 * gain.log10() - db).abs() < 0.01, "{percent} %");
        }
        for (percent, gain) in [(100, 1.0), (50, 0.125), (20, 0.008)] {
            assert!((Curve::Cubic.gain(percent) - gain).abs() < 1e-6);
        }
        for curve in [Curve::Decibels, Curve::Cubic] {
            assert_eq!(curve.gain(0), 0.0);
            assert_eq!(curve.gain(100), 1.0);
            for percent in 0..=100 {
                assert_eq!(curve.percent(curve.gain(percent)), percent);
            }
            // Heard level stays within half a step of the one asked for.
            for gain in [0.0625f32, 0.25, 0.5625, 0.81] {
                let heard = curve.gain(curve.percent(gain));
                assert!(
                    (20.0 * (heard / gain).log10()).abs() < 0.35,
                    "{curve:?} {gain}"
                );
            }
        }
    }

    #[test]
    fn state_gives_track_position_status_and_volume() {
        let mut p = Protocol::default();
        let events = decode(
            &mut p,
            json!({"type":"playback_state","status":"paused","is_active":true,"volume":40,
                "item":{"uri":"spotify:track:abc","entity_type":"track",
                    "decorations":{"playback":{"duration_ms":1000}}},
                "position":{"position_ms":500,"timestamp_ms":1,"speed":0.0}}),
        );
        assert_eq!(
            events,
            [
                RemoteEvent::Track {
                    id: TrackId::new("abc"),
                    duration: Some(Duration::from_secs(1))
                },
                RemoteEvent::Position(Duration::from_millis(500)),
                RemoteEvent::Status(RemoteStatus::Paused),
                RemoteEvent::Volume {
                    heard: CURVE.gain(40),
                    meant: 0.4f32.powi(3),
                },
            ]
        );
    }

    #[test]
    fn quality_is_what_soloist_reports() {
        let mut p = Protocol::default();
        let mut of = |quality: Value| {
            let m = json!({"type":"playback_state","is_active":true,"audio_quality":quality});
            decode(&mut p, m)
        };
        assert_eq!(
            of(json!({"tier":"very_high","source_bit_depth":null})),
            [RemoteEvent::Quality(Some(AudioQuality::Tier(
                QualityTier::VeryHigh
            )))]
        );
        assert_eq!(
            of(json!({"tier":"lossless","source_bit_depth":24})),
            [RemoteEvent::Quality(Some(AudioQuality::Lossless {
                bit_depth: Some(24)
            }))]
        );
        assert_eq!(of(json!({"tier":"unknown"})), [RemoteEvent::Quality(None)]);
        assert!(of(Value::Null).is_empty());
    }

    #[test]
    fn waiting_tracks_and_suggestions_are_told_apart() {
        let mut p = Protocol::default();
        let entry = |source: &str, id: &str| {
            json!({"uid":"q0","source":source,
                "item":{"uri":format!("spotify:track:{id}"),"entity_type":"track"}})
        };
        let m = json!({"type":"queue_changed","previous":[entry("queue", "z")],
            "upcoming":[entry("queue", "a"), entry("queue", "b"), entry("context", "d"),
                entry("autoplay", "c")]});
        assert_eq!(
            decode(&mut p, m),
            [
                RemoteEvent::Waiting(vec![TrackId::new("a"), TrackId::new("b")]),
                RemoteEvent::Upcoming(vec!["a".into(), "b".into(), "d".into()]),
                RemoteEvent::Suggestions(vec![TrackId::new("c")]),
            ]
        );
    }

    #[test]
    fn another_devices_playback_is_not_ours() {
        let mut p = Protocol::default();
        decode(&mut p, json!({"type":"device_changed","is_active":true}));
        assert_eq!(
            decode(&mut p, json!({"type":"device_changed","is_active":false})),
            [RemoteEvent::Inactive]
        );
        // Known from the first message on when it was so before the start.
        assert_eq!(
            decode(
                &mut Protocol::default(),
                json!({"type":"auth_state","logged_in":true,"is_active":false})
            ),
            [RemoteEvent::Inactive]
        );
        let elsewhere = |e| RemoteEvent::Elsewhere(Box::new(e));
        assert!(p.active == Some(false) && !p.elsewhere());
        let state = |uri: &str| {
            json!({"type":"playback_state","status":"playing","is_active":false,"volume":11,
                "audio_quality":{"tier":"lossless"},
                "item":{"uri":uri,"decorations":{"playback":{"duration_ms":1000}}},
                "position":{"position_ms":500,"timestamp_ms":0,"speed":1}})
        };
        assert_eq!(
            decode(&mut p, state("spotify:track:b")),
            [
                elsewhere(RemoteEvent::Track {
                    id: TrackId::new("b"),
                    duration: Some(Duration::from_secs(1))
                }),
                elsewhere(RemoteEvent::Position(Duration::from_millis(500))),
                elsewhere(RemoteEvent::Status(RemoteStatus::Playing)),
            ]
        );
        let episode = TrackId::episode("e");
        assert!(matches!(
            &decode(&mut p, state(episode.as_str()))[0],
            RemoteEvent::Elsewhere(e) if matches!(&**e, RemoteEvent::Track { id, .. } if *id == episode)
        ));
        assert_eq!(
            decode(&mut p, state("spotify:local:c")),
            [elsewhere(RemoteEvent::Status(RemoteStatus::Idle))]
        );
        // Playing here again takes the account's playback back first.
        let sent = p.encode(&RemoteCommand::Play(TrackId::new("a")));
        assert_eq!(sent[0]["command"], "activate");
        assert_eq!(sent[1]["command"], "play");
        let sent = p.encode(&RemoteCommand::Play(episode));
        assert_eq!(sent[1]["uri"], "spotify:episode:e");
        let sent = p.encode(&RemoteCommand::Resume);
        assert_eq!(sent[0]["command"], "activate");
        assert_eq!(sent[1]["command"], "play");
        assert_eq!(
            decode(&mut p, json!({"type":"device_changed","is_active":true})),
            [RemoteEvent::Active]
        );
    }

    #[test]
    fn errors_belong_to_the_oldest_unanswered_command() {
        let mut p = Protocol::default();
        p.encode(&RemoteCommand::Seek(Duration::ZERO));
        p.encode(&RemoteCommand::SetVolume(1.0));
        p.encode(&RemoteCommand::Play(TrackId::new("a")));
        p.encode(&RemoteCommand::Enqueue(TrackId::new("b")));
        let ok = json!({"type":"command_result","command":"set_volume"});
        assert!(decode(&mut p, ok).is_empty());
        let e = decode(&mut p, json!({"type":"error","message":"no such track"}));
        assert!(matches!(
            e[..],
            [RemoteEvent::PlayFailed(SourceError::Other(_))]
        ));
        let e = decode(&mut p, json!({"type":"error","message":"no"}));
        assert_eq!(e, [RemoteEvent::EnqueueFailed]);
    }
}
