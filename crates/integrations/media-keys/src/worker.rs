//! Nit koja drži sistemski objekat (`souvlaki`, na Linuxu MPRIS servis).
//!
//! `souvlaki` objekat nije `Send` na svim platformama (Windows drži COM objekte, `hwnd`
//! je sirovi pokazivač), a port traži `Send`. Zato objekat pravimo i koristimo samo u
//! jednoj namenskoj niti, a adapter joj šalje zahteve kanalom i čeka odgovor.

#[cfg(target_os = "linux")]
use crate::mpris::connect;
#[cfg(not(target_os = "linux"))]
use crate::souvlaki_controls::connect;
use duckify_domain::ports::{MediaControls, MediaKey, NowPlayingInfo, PlaybackStatus};
use duckify_domain::SystemError;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

/// Podešavanja OS integracije.
#[derive(Clone)]
pub struct SystemConfig {
    /// Ime koje OS prikazuje (Linux).
    pub display_name: String,
    /// D-Bus ime: servis postaje `org.mpris.MediaPlayer2.<dbus_name>` (Linux).
    pub dbus_name: String,
    /// `HWND` glavnog prozora kao broj (obavezno na Windows-u, drugde se ignoriše).
    pub hwnd: Option<usize>,
    /// Prikazuje prozor aplikacije kad korisnik to zatraži iz sistemskog plejera (Linux).
    pub raise: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            display_name: "Duckify".into(),
            dbus_name: "duckify".into(),
            hwnd: None,
            raise: None,
        }
    }
}

pub(crate) type KeyHandler = Box<dyn Fn(MediaKey) + Send + Sync>;
type Reply = mpsc::SyncSender<Result<(), SystemError>>;

enum Request {
    Attach(KeyHandler, Reply),
    Metadata(NowPlayingInfo, Reply),
    Status(PlaybackStatus, Reply),
}

/// Ono što nit zaista poziva; u produkciji sistem, u testovima lažnjak.
pub(crate) trait OsControls {
    fn attach(&mut self, on_key: KeyHandler) -> Result<(), String>;
    fn set_metadata(&mut self, info: &NowPlayingInfo) -> Result<(), String>;
    fn set_playback(&mut self, status: PlaybackStatus) -> Result<(), String>;
}

/// `MediaControls` port preko sistema. Vidi dokumentaciju crate-a za obaveze Shell-a.
pub struct SystemMediaControls {
    tx: Option<mpsc::Sender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for SystemMediaControls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemMediaControls")
            .finish_non_exhaustive()
    }
}

impl SystemMediaControls {
    /// Pokreće nit i u njoj pravi OS integraciju. Greška ako OS odbije (nema D-Bus-a,
    /// nema `hwnd` na Windows-u...).
    pub fn new(config: SystemConfig) -> Result<Self, SystemError> {
        #[cfg(target_os = "windows")]
        if config.hwnd.is_none() {
            return Err(SystemError::Backend(
                "Windows media controls require the main window HWND".into(),
            ));
        }
        Self::spawn(move || connect(&config))
    }

    pub(crate) fn spawn<C, F>(make: F) -> Result<Self, SystemError>
    where
        C: OsControls + 'static,
        F: FnOnce() -> Result<C, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<Request>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), SystemError>>(1);
        let worker = std::thread::Builder::new()
            .name("duckify-media-keys".into())
            .spawn(move || {
                let mut controls = match make() {
                    Ok(c) => {
                        let _ = ready_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(SystemError::Backend(e)));
                        return;
                    }
                };
                run(&mut controls, rx);
            })
            .map_err(|e| SystemError::Backend(e.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx: Some(tx),
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                let _ = worker.join();
                Err(SystemError::Backend("nit medijskih tastera je pala".into()))
            }
        }
    }

    fn call(&self, make: impl FnOnce(Reply) -> Request) -> Result<(), SystemError> {
        let dead = || SystemError::Backend("media keys thread is not running".into());
        let tx = self.tx.as_ref().ok_or_else(dead)?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(make(reply_tx)).map_err(|_| dead())?;
        reply_rx.recv().map_err(|_| dead())?
    }
}

fn run(controls: &mut impl OsControls, rx: mpsc::Receiver<Request>) {
    // Kanal se zatvara kad se adapter ugasi (Drop), i tada nit izlazi.
    for req in rx {
        let (result, reply) = match req {
            Request::Attach(on_key, reply) => (controls.attach(on_key), reply),
            Request::Metadata(info, reply) => (controls.set_metadata(&info), reply),
            Request::Status(status, reply) => (controls.set_playback(status), reply),
        };
        let _ = reply.send(result.map_err(SystemError::Backend));
    }
}

impl MediaControls for SystemMediaControls {
    fn attach(&mut self, on_key: Box<dyn Fn(MediaKey) + Send + Sync>) -> Result<(), SystemError> {
        self.call(|r| Request::Attach(on_key, r))
    }

    fn set_metadata(&mut self, info: &NowPlayingInfo) -> Result<(), SystemError> {
        let info = info.clone();
        self.call(|r| Request::Metadata(info, r))
    }

    fn set_status(&mut self, status: PlaybackStatus) -> Result<(), SystemError> {
        self.call(|r| Request::Status(status, r))
    }
}

impl Drop for SystemMediaControls {
    fn drop(&mut self) {
        // Zatvaranje kanala gasi nit; sistemski objekat se tamo oslobađa (detach).
        self.tx.take();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct Log {
        metadata: Vec<NowPlayingInfo>,
        status: Vec<PlaybackStatus>,
        handler: Option<KeyHandler>,
        dropped: bool,
    }

    struct Fake(Arc<Mutex<Log>>);

    impl OsControls for Fake {
        fn attach(&mut self, h: KeyHandler) -> Result<(), String> {
            self.0.lock().unwrap().handler = Some(h);
            Ok(())
        }
        fn set_metadata(&mut self, info: &NowPlayingInfo) -> Result<(), String> {
            if info.title.is_empty() {
                return Err("prazan naslov".into());
            }
            self.0.lock().unwrap().metadata.push(info.clone());
            Ok(())
        }
        fn set_playback(&mut self, s: PlaybackStatus) -> Result<(), String> {
            self.0.lock().unwrap().status.push(s);
            Ok(())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.lock().unwrap().dropped = true;
        }
    }

    fn fake() -> (SystemMediaControls, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log::default()));
        let l = Arc::clone(&log);
        let c = SystemMediaControls::spawn(move || Ok(Fake(l))).unwrap();
        (c, log)
    }

    #[test]
    fn metapodaci_i_status_stizu_do_os_a() {
        let (mut c, log) = fake();
        let info = NowPlayingInfo {
            title: "Pesma".into(),
            ..Default::default()
        };
        c.set_metadata(&info).unwrap();
        c.set_status(PlaybackStatus::Playing {
            position: Duration::from_secs(1),
        })
        .unwrap();
        let l = log.lock().unwrap();
        assert_eq!(l.metadata, vec![info]);
        assert_eq!(l.status.len(), 1);
    }

    #[test]
    fn greska_os_a_se_vraca_pozivaocu() {
        let (mut c, _log) = fake();
        let err = c.set_metadata(&NowPlayingInfo::default()).unwrap_err();
        assert_eq!(err, SystemError::Backend("prazan naslov".into()));
    }

    #[test]
    fn tasteri_stizu_do_callbacka() {
        let (mut c, log) = fake();
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        c.attach(Box::new(move |k| {
            let _ = tx.lock().unwrap().send(k);
        }))
        .unwrap();
        {
            let l = log.lock().unwrap();
            let h = l.handler.as_ref().unwrap();
            h(MediaKey::Next);
        }
        assert_eq!(rx.try_recv().unwrap(), MediaKey::Next);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn greska_pri_pravljenju() {
        let r = SystemMediaControls::spawn(|| Err::<Fake, _>("nema D-Bus-a".into()));
        assert_eq!(r.unwrap_err(), SystemError::Backend("nema D-Bus-a".into()));
    }

    #[test]
    fn drop_gasi_nit_i_oslobadja_os_objekat() {
        let (c, log) = fake();
        drop(c);
        assert!(log.lock().unwrap().dropped);
    }

    #[test]
    fn noop_i_show_track() {
        let mut n = crate::NoopMediaControls;
        let t = duckify_domain::testing::fake_track("a", "b", "c", "d");
        crate::show_track(&mut n, &t).unwrap();
    }

    #[test]
    fn adapter_je_send() {
        fn assert_send<T: Send>() {}
        assert_send::<SystemMediaControls>();
    }
}
