//! Duckify that came with a `.deb`, which only an administrator can replace.
//!
//! The system asks the user for the password (`pkexec`) and starts the installed Duckify
//! once more, as root and with [`FLAG`]. That one gets the package through a pipe and
//! checks the signature itself, so a file that somebody changed in the meantime, or a
//! package that is not ours, is never installed as root.

use crate::release::{Release, MAX_PACKAGE};
use crate::{verify, Permit, UpdateError};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

/// Has to match `packaging/linux/dev.duckify.app.policy`.
pub const FLAG: &str = "--install-update";
const PROGRAM: &str = "/usr/bin/duckify";
const POLICY: &str = "/usr/share/polkit-1/actions/dev.duckify.app.policy";
const PKEXEC: &str = "/usr/bin/pkexec";

/// Where root keeps the package while it is installed. Nobody else can change it there.
const DIR: &str = "/var/cache/duckify-update";
const MAX_TEXT: usize = 64 * 1024;

/// What the one that runs as root says once it may begin.
const READY: u8 = b'+';
const LOOK_FOR_CANCEL: Duration = Duration::from_millis(100);

/// The program, if this copy of it belongs to the package.
pub(crate) fn program() -> Option<PathBuf> {
    // After an update from elsewhere the name of the running one ends with " (deleted)".
    let exe = std::env::current_exe().ok()?;
    let ours = exe.to_str()?.trim_end_matches(" (deleted)") == PROGRAM;
    (ours && Path::new("/var/lib/dpkg/info/duckify.list").exists()).then(|| PROGRAM.into())
}

/// Whether the system can ask for the password. That somebody is there to show the
/// question is known only once it is asked.
pub(crate) fn can_ask() -> bool {
    [PKEXEC, POLICY].iter().all(|p| Path::new(p).exists())
}

/// A package with what proves that it is ours.
pub(crate) struct Parcel<'a> {
    pub tag: &'a str,
    pub manifest: &'a [u8],
    pub signature: &'a [u8],
    pub package: &'a [u8],
}

impl Parcel<'_> {
    fn send(&self, to: &mut impl Write) -> std::io::Result<()> {
        let parts = [
            self.tag.as_bytes(),
            self.manifest,
            self.signature,
            self.package,
        ];
        for part in parts {
            to.write_all(&(part.len() as u64).to_le_bytes())?;
            to.write_all(part)?;
        }
        to.flush()
    }
}

fn receive(from: &mut impl Read, max: usize) -> Result<Vec<u8>, UpdateError> {
    let mut length = [0; 8];
    from.read_exact(&mut length)?;
    let length = u64::from_le_bytes(length);
    if length > max as u64 {
        return Err(UpdateError::TooLarge);
    }
    let mut bytes = Vec::new();
    from.take(length).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != length {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(bytes)
}

/// Asks for the password and has the package installed.
pub(crate) fn install(parcel: &Parcel, permit: &Permit) -> Result<(), UpdateError> {
    let mut command = Command::new(PKEXEC);
    // Without the other way to ask, which is in the terminal Duckify was started from.
    command.args(["--disable-internal-agent", PROGRAM, FLAG]);
    ask(&mut command, parcel, permit)
}

fn ask(command: &mut Command, parcel: &Parcel, permit: &Permit) -> Result<(), UpdateError> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Ctrl+C in the terminal must not stop the package manager halfway.
        .process_group(0)
        .spawn()?;
    let mut input = child.stdin.take();
    let (say, heard) = mpsc::channel();
    if let Some(mut output) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut answer = [0];
            let _ = say.send(output.read_exact(&mut answer).is_ok() && answer[0] == READY);
            let _ = std::io::copy(&mut output, &mut std::io::sink());
        });
    }
    let permitted = loop {
        match heard.recv_timeout(LOOK_FOR_CANCEL) {
            Ok(true) => break permit.replace(),
            // How it ended says why.
            Ok(false) | Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                if let Err(e) = permit.go_on() {
                    // Takes the question away.
                    let _ = child.kill();
                    break Err(e);
                }
            }
        }
    };
    if let Err(e) = permitted {
        // If it is running already, it gets nothing and ends.
        drop(input);
        let _ = child.wait();
        return Err(e);
    }
    if let Some(input) = &mut input {
        // It ends early only with an error of its own.
        let _ = parcel.send(input);
    }
    drop(input);
    let out = child.wait_with_output()?;
    let error = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    match out.status.code() {
        Some(0) => Ok(()),
        // These two are pkexec's own.
        Some(126) => Err(UpdateError::Cancelled),
        Some(127) => Err(UpdateError::NotAllowed(error)),
        _ => Err(UpdateError::Install(error)),
    }
}

/// The side that runs as root. `current` and `key` are those of this build, so it
/// installs only a newer Duckify that was signed with our key.
pub fn install_as_root(current: &str, key: Option<&str>) -> Result<(), String> {
    let root = std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0);
    if !root {
        return Err("only for updates, started by Duckify itself".into());
    }
    let mut out = std::io::stdout();
    out.write_all(&[READY])
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())?;
    let (name, package) =
        accept(&mut std::io::stdin().lock(), current, key).map_err(|e| e.to_string())?;
    let result = put(&name, &package).and_then(|file| apt(&file));
    let _ = std::fs::remove_dir_all(DIR);
    result.map_err(|e| e.to_string())
}

/// The package that came through the pipe and its name, if it is the one that was signed.
fn accept(
    from: &mut impl Read,
    current: &str,
    key: Option<&str>,
) -> Result<(String, Vec<u8>), UpdateError> {
    let tag = receive(from, MAX_TEXT)?;
    let manifest = receive(from, MAX_TEXT)?;
    let signature = receive(from, MAX_TEXT)?;
    let package = receive(from, MAX_PACKAGE)?;
    let tag = String::from_utf8(tag).map_err(|e| UpdateError::Answer(e.to_string()))?;
    let release = Release::deb(&tag)?;
    if !release.newer_than(current)? {
        return Err(UpdateError::Answer(format!("{tag} is not newer")));
    }
    let name = release.package_name();
    let key = key.ok_or(UpdateError::Signature)?;
    let hash = verify::signed_hash(key, &manifest, &signature, &name)?;
    if !verify::matches(&package, &hash) {
        return Err(UpdateError::Hash);
    }
    Ok((name, package))
}

fn put(name: &str, package: &[u8]) -> Result<PathBuf, UpdateError> {
    let _ = std::fs::remove_dir_all(DIR);
    // Whatever the user's umask is, only root can get in.
    std::fs::DirBuilder::new().mode(0o700).create(DIR)?;
    let path = Path::new(DIR).join(name);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(package)?;
    file.sync_all()?;
    Ok(path)
}

/// Through apt, because a new version may need another library.
fn apt(package: &Path) -> Result<(), UpdateError> {
    let out = Command::new("/usr/bin/apt-get")
        .env_clear()
        .env("PATH", "/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("LC_ALL", "C.UTF-8")
        .args(["install", "--yes", "--no-remove"])
        // The system may be installing its own updates.
        .args(["-o", "DPkg::Lock::Timeout=120"])
        .arg(package)
        .stdin(Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    Err(UpdateError::Install(format!("apt-get: {}", error.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{available, updater};
    use crate::verify::tests::{hex, sign};
    use crate::{Install, Status};
    use aws_lc_rs::digest::{digest, SHA256};
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::KeyPair as _;

    #[test]
    fn root_takes_only_a_newer_package_that_was_signed() {
        let ours = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let key = hex(ours.public_key().as_ref());
        let name = Release::deb("v1.1.0").unwrap().package_name();
        assert!(name.starts_with("Duckify-v1.1.0-linux-") && name.ends_with(".deb"));
        let manifest = format!("{}  {name}\n", hex(digest(&SHA256, b"package").as_ref()));
        let signature = sign(&ours, &manifest);
        let sent = |tag: &str, package: &[u8]| {
            let mut pipe = Vec::new();
            let (manifest, signature) = (manifest.as_bytes(), &signature[..]);
            let parcel = Parcel {
                tag,
                manifest,
                signature,
                package,
            };
            parcel.send(&mut pipe).unwrap();
            pipe
        };
        let good = sent("v1.1.0", b"package");
        let take = |pipe: &[u8], current: &str, key: Option<&str>| {
            accept(&mut &pipe[..], current, key).map_err(|e| e.to_string())
        };
        let taken = take(&good, "1.0.0", Some(&key)).unwrap();
        assert_eq!(taken, (name, b"package".to_vec()));

        assert!(take(&good, "1.1.0", Some(&key)).is_err(), "not newer");
        assert!(take(&good, "1.0.0", None).is_err(), "built without a key");
        assert!(take(&good[..good.len() - 1], "1.0.0", Some(&key)).is_err());
        assert!(take(b"", "1.0.0", Some(&key)).is_err());
        assert!(take(&[255; 64], "1.0.0", Some(&key)).is_err(), "too large");
        for changed in [sent("v1.1.0", b"packagE"), sent("v1.2.0", b"package")] {
            assert!(take(&changed, "1.0.0", Some(&key)).is_err());
        }
        assert!(take(&sent("v1.1.0/../x", b"package"), "1.0.0", Some(&key)).is_err());
    }

    /// Asks a shell script in place of the system, and cancels if `cancel`.
    fn answer(script: &str, cancel: bool) -> (Result<(), UpdateError>, Status) {
        let found = available(Install::WithPassword);
        let u = updater(Status::Preparing(found));
        let cancelled = u.state().cancelled.clone();
        let permit = Permit {
            updater: &u,
            cancelled: &cancelled,
        };
        let parcel = Parcel {
            tag: "v1.1.0",
            manifest: b"",
            signature: b"",
            package: &[7; 200_000],
        };
        let canceller = cancel.then(|| {
            let u = u.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                u.cancel();
            })
        });
        let result = ask(Command::new("sh").args(["-c", script]), &parcel, &permit);
        if let Some(c) = canceller {
            c.join().unwrap();
        }
        (result, u.status())
    }

    #[tokio::test]
    async fn waits_for_the_password_and_then_hands_the_package_over() {
        // Three lengths with their texts, and the package with its own.
        let script = "printf +; [ $(wc -c) = 200038 ]";
        let (result, status) = answer(script, false);
        result.unwrap();
        assert!(matches!(status, Status::Installing(_)));

        let (result, _) = answer("exit 126", false);
        assert!(matches!(result, Err(UpdateError::Cancelled)));
        let (result, _) = answer("echo nobody >&2; exit 127", false);
        assert!(matches!(result, Err(UpdateError::NotAllowed(e)) if e == "nobody"));
        let (result, _) = answer("printf +; echo full >&2; exit 1", false);
        assert!(matches!(result, Err(UpdateError::Install(e)) if e == "full"));
    }

    #[tokio::test]
    async fn cancelling_takes_the_question_away() {
        let start = std::time::Instant::now();
        let (result, status) = answer("exec sleep 20", true);
        assert!(matches!(result, Err(UpdateError::Cancelled)));
        assert!(matches!(status, Status::Available(_)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
