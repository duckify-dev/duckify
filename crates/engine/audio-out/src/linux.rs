//! Linux: PulseAudio's protocol, which PipeWire speaks too, so this is the sound server
//! of nearly every desktop. Without a server the sound goes straight to ALSA.
//!
//! Not through ALSA alone: it names its outputs "hw:CARD=PCH,DEV=0", does not tell when
//! one appears, and reaches the sound server only with a plugin that some systems lack.

use crate::device::{Backend, ErrorSink, OpenStream};
use crate::ring::{RenderHandle, MAX_DEVICE_RATE};
use crate::stream::CpalBackend;
use duckify_domain::ports::{DeviceEvent, DeviceWatcher};
use duckify_domain::{AudioFormat, OutputError};
use pulseaudio::protocol::{self, Command, SampleFormat, SinkInfo, SubscriptionEventFacility};
use pulseaudio::{AsPlaybackSource, Client, ClientError, PlaybackStream};
use std::ffi::{CStr, CString};
use std::future::Future;
use std::io::BufReader;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

const NAME: &CStr = c"Duckify";
/// Also the name of the icon and of the desktop file (`packaging/linux`).
const APP_ID: &CStr = c"duckify";

/// Sound that waits in the server, besides our own buffer. Pausing is late by this much.
const LATENCY: Duration = Duration::from_millis(80);
const CHANNELS: u8 = 2;
const SAMPLE: usize = std::mem::size_of::<f32>();
const FRAME: usize = SAMPLE * CHANNELS as usize;

/// Stands in for the outputs of a computer that has none.
const NO_OUTPUT: &[u8] = b"auto_null";
/// PipeWire does not answer until its session manager runs, which can be after Duckify
/// when both start with the system. Then it is as if there was no output yet.
const PATIENCE: Duration = Duration::from_secs(2);
/// How often a missing server is looked for.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// Bytes in the sound server's password.
const COOKIE: usize = 256;

/// One connection for the whole app: the library ends the thread behind a connection
/// only when the server closes it.
static CLIENT: Mutex<Option<Client>> = Mutex::new(None);
/// There was a server in this run. If it goes away it is being restarted, and taking
/// the sound card for ourselves meanwhile would leave it without one.
static HAD_SERVER: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn failed(e: impl std::fmt::Display) -> OutputError {
    OutputError::Backend(e.to_string())
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for an answer of the server, but not forever.
fn ask<T>(question: impl Future<Output = Result<T, ClientError>>) -> Result<T, OutputError> {
    let mut question = std::pin::pin!(question);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let end = Instant::now() + PATIENCE;
    loop {
        if let Poll::Ready(answer) = question.as_mut().poll(&mut Context::from_waker(&waker)) {
            return answer.map_err(|e| match e {
                ClientError::Disconnected | ClientError::Io(_) => OutputError::DeviceLost,
                other => failed(other),
            });
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(failed("the sound server does not answer"));
        }
        std::thread::park_timeout(left);
    }
}

/// `None` = this computer has no sound server.
fn client() -> Option<Client> {
    let mut client = lock(&CLIENT);
    if let Some(c) = client.as_ref() {
        if ask(c.server_info()).err() != Some(OutputError::DeviceLost) {
            return Some(c.clone());
        }
    }
    *client = connect()
        .and_then(|socket| Client::new_unix(NAME, socket, Some(cookie())))
        .map_err(|error| tracing::debug!(%error, "no sound server"))
        .ok();
    if client.is_some() {
        HAD_SERVER.store(true, Ordering::Relaxed);
    }
    client.clone()
}

fn connect() -> Result<UnixStream, ClientError> {
    let path = pulseaudio::socket_path_from_env().ok_or(ClientError::ServerUnavailable)?;
    Ok(UnixStream::connect(path)?)
}

/// The user's password for the sound server. The file is made by the first program that
/// uses the usual library, which may not have happened yet. The server then goes by the
/// user's id, but it does not answer to a password of another length.
fn cookie() -> Vec<u8> {
    let file = pulseaudio::cookie_path_from_env();
    file.and_then(|p| std::fs::read(p).ok())
        .filter(|c| c.len() == COOKIE)
        .unwrap_or_else(|| vec![0; COOKIE])
}

/// Asked when there is no server.
fn restarting() -> bool {
    HAD_SERVER.load(Ordering::Relaxed)
}

/// An output and the name it is shown under.
struct Sink {
    shown: String,
    info: SinkInfo,
}

fn sinks(client: &Client) -> Result<Vec<Sink>, OutputError> {
    Ok(named(ask(client.list_sinks())?))
}

/// Two outputs of the same kind have the same description, and the choice is remembered
/// by the name that is shown.
fn named(list: Vec<SinkInfo>) -> Vec<Sink> {
    let text = |s: &CStr| s.to_string_lossy().into_owned();
    let description = |s: &SinkInfo| s.description.as_deref().map_or(text(&s.name), text);
    let all: Vec<String> = list.iter().map(description).collect();
    list.into_iter()
        .zip(&all)
        .filter(|(info, _)| info.name.as_bytes() != NO_OUTPUT)
        .map(|(info, shown)| {
            let same = all.iter().filter(|other| *other == shown).count();
            let shown = if same > 1 {
                format!("{shown} ({})", text(&info.name))
            } else {
                shown.clone()
            };
            Sink { shown, info }
        })
        .collect()
}

fn default_sink(client: &Client) -> Option<Sink> {
    let default = ask(client.server_info()).ok()?.default_sink_name?;
    let all = sinks(client).ok()?;
    all.into_iter().find(|s| s.info.name == default)
}

/// PipeWire's name of the output with this name (as in [`crate::list_devices`]), for a
/// program that opens it by itself; `None` while there is no such output.
pub fn endpoint_id(name: &str) -> Result<Option<String>, OutputError> {
    let client = client().ok_or(OutputError::NoDevice)?;
    let all = sinks(&client)?;
    let found = all.into_iter().find(|s| s.shown == name);
    Ok(found.map(|s| s.info.name.to_string_lossy().into_owned()))
}

/// Whether the sound server is PipeWire, which a program can ask for an output by name.
pub fn has_pipewire() -> bool {
    let about = client().and_then(|c| ask(c.server_info()).ok());
    about
        .and_then(|about| about.server_name)
        .is_some_and(|name| name.to_string_lossy().contains("PipeWire"))
}

/// The sound server, or ALSA where there is none.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LinuxBackend;

impl Backend for LinuxBackend {
    fn devices(&self) -> Result<Vec<String>, OutputError> {
        match client() {
            Some(c) => Ok(sinks(&c)?.into_iter().map(|s| s.shown).collect()),
            None if restarting() => Ok(Vec::new()),
            None => Ok(CpalBackend
                .devices()?
                .into_iter()
                .filter(|name| worth_showing(name))
                .collect()),
        }
    }

    fn default_device(&self) -> Option<String> {
        match client() {
            Some(c) => default_sink(&c).map(|s| s.shown),
            None if restarting() => None,
            None => CpalBackend.default_device(),
        }
    }

    fn open(
        &self,
        name: Option<&str>,
        render: RenderHandle,
        on_error: ErrorSink,
    ) -> Result<Box<dyn OpenStream>, OutputError> {
        match client() {
            Some(c) => open(&c, name, render),
            None if restarting() => Err(OutputError::NoDevice),
            None => CpalBackend.open(name, render, on_error),
        }
    }
}

/// ALSA offers every sound card in a dozen ways, most of them for special purposes.
fn worth_showing(alsa_name: &str) -> bool {
    alsa_name == "default" || alsa_name.starts_with("plughw:")
}

fn open(
    client: &Client,
    name: Option<&str>,
    render: RenderHandle,
) -> Result<Box<dyn OpenStream>, OutputError> {
    let sink = match name {
        Some(wanted) => Some(
            sinks(client)?
                .into_iter()
                .find(|s| s.shown == wanted)
                .ok_or(OutputError::NoDevice)?,
        ),
        None => default_sink(client),
    };
    // The rate of the output, so that only one of us converts.
    let rate = sink
        .as_ref()
        .map(|s| s.info.sample_spec.sample_rate)
        .filter(|r| (8_000..=MAX_DEVICE_RATE).contains(r))
        .unwrap_or(48_000);
    let bytes = |time: Duration| {
        let frames = u64::from(rate) * time.as_millis() as u64 / 1000;
        frames as u32 * FRAME as u32
    };

    let mut props = protocol::Props::new();
    props.set(protocol::Prop::MediaName, NAME);
    props.set(protocol::Prop::MediaRole, c"music");
    props.set(protocol::Prop::ApplicationName, NAME);
    props.set(protocol::Prop::ApplicationId, APP_ID);
    props.set(protocol::Prop::ApplicationIconName, APP_ID);
    let params = protocol::PlaybackStreamParams {
        sample_spec: protocol::SampleSpec {
            format: SampleFormat::Float32Le,
            channels: CHANNELS,
            sample_rate: rate,
        },
        channel_map: protocol::ChannelMap::stereo(),
        // Only a chosen output is named. With a name, the server would keep the sound
        // there when the user makes another output the default.
        sink_name: name.and(sink.as_ref()).map(|s| s.info.name.clone()),
        buffer_attr: protocol::stream::BufferAttr {
            max_length: u32::MAX,
            target_length: bytes(LATENCY),
            pre_buffering: u32::MAX,
            minimum_request_length: bytes(LATENCY / 4),
            ..Default::default()
        },
        flags: protocol::stream::StreamFlags {
            start_corked: true,
            adjust_latency: true,
            ..Default::default()
        },
        props,
        ..Default::default()
    };

    let mut samples = vec![0f32; bytes(LATENCY * 2) as usize / SAMPLE];
    let over = Over::default();
    let ended = over.0.clone();
    let source = move |out: &mut [u8]| {
        if ended.load(Ordering::Acquire) {
            return 0;
        }
        fill(out, &mut samples, |s| render_into(&render, s))
    };
    let stream = ask(client.create_playback_stream(params, source.as_playback_source()))?;
    // The server can have its own idea, if the user once moved the sound elsewhere.
    let name = match ask(client.sink_info(stream.sink())) {
        Ok(info) => sinks(client)?
            .into_iter()
            .find(|s| s.info.index == info.index)
            .map(|s| s.shown),
        Err(_) => sink.map(|s| s.shown),
    };
    let format = AudioFormat::new(rate, u16::from(CHANNELS));
    tracing::info!("opened output {name:?}: {rate} Hz, through the sound server");
    Ok(Box::new(ServerStream {
        stream: Some(stream),
        over,
        name,
        format,
    }))
}

fn render_into(render: &RenderHandle, out: &mut [f32]) {
    render.render(out, usize::from(CHANNELS));
}

/// Fills whole frames of `out` and gives their length in bytes. Zero would end the
/// stream, so a request for less than one frame is answered with silence.
fn fill(out: &mut [u8], samples: &mut [f32], render: impl Fn(&mut [f32])) -> usize {
    let bytes = out.len() - out.len() % FRAME;
    if bytes == 0 {
        out.fill(0);
        return out.len();
    }
    for part in out[..bytes].chunks_mut(samples.len() * SAMPLE) {
        let samples = &mut samples[..part.len() / SAMPLE];
        render(samples);
        for (to, sample) in part.chunks_exact_mut(SAMPLE).zip(samples) {
            to.copy_from_slice(&sample.to_le_bytes());
        }
    }
    bytes
}

/// Ends the source of a stream, also of one that the server starts only after nobody
/// waits for it any more. Two streams would share the sound between them.
#[derive(Default)]
struct Over(Arc<AtomicBool>);

impl Drop for Over {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct ServerStream {
    stream: Option<PlaybackStream>,
    over: Over,
    name: Option<String>,
    format: AudioFormat,
}

impl OpenStream for ServerStream {
    fn name(&self) -> Option<String> {
        self.name.clone()
    }

    fn format(&self) -> AudioFormat {
        self.format
    }

    fn play(&mut self) -> Result<(), OutputError> {
        match &self.stream {
            Some(s) => ask(s.uncork()),
            None => Err(OutputError::DeviceLost),
        }
    }
}

impl Drop for ServerStream {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            // The last thing it was given is a fade to silence, which is still to be
            // played. The next stream goes on with the same buffer, so this one takes
            // nothing more from it.
            self.over.0.store(true, Ordering::Release);
            std::thread::sleep(LATENCY);
            let _ = ask(stream.delete());
        }
    }
}

/// Hears from the sound server when outputs come and go.
#[derive(Default)]
pub(crate) struct ServerWatcher {
    shared: Arc<Watched>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Watched {
    stop: AtomicBool,
    /// Closed to wake the thread up.
    socket: Mutex<Option<UnixStream>>,
}

impl DeviceWatcher for ServerWatcher {
    fn start(
        &mut self,
        on_event: Box<dyn Fn(DeviceEvent) + Send + Sync>,
    ) -> Result<(), OutputError> {
        if self.thread.is_some() {
            return Ok(());
        }
        self.shared = Arc::default();
        let shared = self.shared.clone();
        let thread = std::thread::Builder::new()
            .name("duckify-device-watcher".into())
            .spawn(move || watch(&shared, &on_event))
            .map_err(failed)?;
        self.thread = Some(thread);
        Ok(())
    }

    fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(socket) = lock(&self.shared.socket).as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

impl Drop for ServerWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn watch(shared: &Watched, on_event: &dyn Fn(DeviceEvent)) {
    let stopped = || shared.stop.load(Ordering::SeqCst);
    let mut missed = false;
    while !stopped() {
        if let Ok((mut socket, version)) = subscribe(shared) {
            if std::mem::take(&mut missed) {
                // Everything may have changed since the last one.
                on_event(DeviceEvent::DevicesChanged);
                on_event(DeviceEvent::DefaultOutputChanged);
            }
            while let Ok((_, command)) = protocol::read_command_message(&mut socket, version) {
                if let Some(event) = event(&command) {
                    on_event(event);
                }
            }
            *lock(&shared.socket) = None;
            if !stopped() {
                tracing::warn!("the sound server is gone");
                on_event(DeviceEvent::DeviceLost);
            }
        }
        missed = true;
        if !stopped() {
            std::thread::park_timeout(LOOK_AGAIN);
        }
    }
}

fn event(command: &Command) -> Option<DeviceEvent> {
    use protocol::SubscriptionEventType::Changed;
    let Command::SubscribeEvent(e) = command else {
        return None;
    };
    match e.event_facility {
        // Changed: its volume, most of the time.
        SubscriptionEventFacility::Sink if e.event_type != Changed => {
            Some(DeviceEvent::DevicesChanged)
        }
        SubscriptionEventFacility::Server => Some(DeviceEvent::DefaultOutputChanged),
        _ => None,
    }
}

/// A connection of its own, because the client does not pass events on.
fn subscribe(shared: &Watched) -> Result<(BufReader<UnixStream>, u16), Box<dyn std::error::Error>> {
    let socket = connect()?;
    *lock(&shared.socket) = Some(socket.try_clone()?);
    if shared.stop.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    let mut socket = BufReader::new(socket);
    let auth = protocol::AuthParams {
        version: protocol::MAX_VERSION,
        supports_shm: false,
        supports_memfd: false,
        cookie: cookie(),
    };
    let latest = protocol::MAX_VERSION;
    protocol::write_command_message(socket.get_mut(), 0, &Command::Auth(auth), latest)?;
    let (_, reply) = protocol::read_reply_message::<protocol::AuthReply>(&mut socket, latest)?;
    let version = reply.version.min(latest);

    let mut props = protocol::Props::new();
    props.set(protocol::Prop::ApplicationName, CString::from(NAME));
    let name = Command::SetClientName(props);
    protocol::write_command_message(socket.get_mut(), 1, &name, version)?;
    protocol::read_reply_message::<protocol::SetClientNameReply>(&mut socket, version)?;

    let mask = protocol::SubscriptionMask::SINK | protocol::SubscriptionMask::SERVER;
    protocol::write_command_message(socket.get_mut(), 2, &Command::Subscribe(mask), version)?;
    protocol::read_ack_message(&mut socket)?;
    Ok((socket, version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(name: &str, description: &str) -> SinkInfo {
        SinkInfo {
            name: CString::new(name).unwrap(),
            description: Some(CString::new(description).unwrap()),
            ..SinkInfo::new_dummy(0)
        }
    }

    #[test]
    fn outputs_are_shown_by_description_and_never_twice_the_same() {
        let list = named(vec![
            sink("alsa.pci", "Built-in Audio"),
            sink("usb.1", "USB DAC"),
            sink("usb.2", "USB DAC"),
            sink("auto_null", "Dummy Output"),
        ]);
        let shown: Vec<&str> = list.iter().map(|s| s.shown.as_str()).collect();
        assert_eq!(
            shown,
            ["Built-in Audio", "USB DAC (usb.1)", "USB DAC (usb.2)"]
        );
    }

    #[test]
    fn fills_whole_frames_also_when_asked_for_more_than_fits_at_once() {
        let mut samples = [0f32; 4];
        let mut out = [0xffu8; 5 * FRAME + 3];
        let n = fill(&mut out, &mut samples, |s| s.fill(0.5));
        assert_eq!(n, 5 * FRAME);
        assert!(out[..n].chunks(SAMPLE).all(|b| b == 0.5f32.to_le_bytes()));
        assert_eq!(fill(&mut [1; 3], &mut samples, |_| ()), 3, "not the end");
    }

    #[test]
    fn alsa_shows_only_plain_outputs() {
        assert!(worth_showing("default"));
        assert!(worth_showing("plughw:CARD=PCH,DEV=0"));
        assert!(!worth_showing("surround51:CARD=PCH,DEV=0"));
    }
}
