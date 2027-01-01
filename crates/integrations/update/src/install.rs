//! Puts a verified package in place of the running app.

use crate::{Permit, UpdateError};
use std::path::{Path, PathBuf};

/// Whether this copy of the app can be replaced.
pub(crate) fn possible() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let app = bundle(&exe);
    #[cfg(windows)]
    let app = Some(exe);
    // The package manager owns a program that came with a `.deb`.
    #[cfg(target_os = "linux")]
    let app = appimage_of(&exe);
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    let app: Option<PathBuf> = {
        let _ = exe;
        None
    };
    app.as_deref().and_then(Path::parent).is_some_and(writable)
}

/// The system may let only an administrator change the folder.
fn writable(dir: &Path) -> bool {
    let probe = dir.join(".duckify-update-check");
    let ok = std::fs::write(&probe, "").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

/// Removes the program that an update replaced, which on Windows cannot be done while it
/// runs, and what is left of an update if Duckify ended in the middle of it.
pub(crate) fn clean_up() {
    #[cfg(target_os = "macos")]
    if let Some(app) = std::env::current_exe().ok().and_then(|exe| bundle(&exe)) {
        let _ = std::fs::remove_dir_all(app.with_file_name(NEW_APP));
    }
    #[cfg(target_os = "linux")]
    if let Some(app) = appimage() {
        let _ = std::fs::remove_file(app.with_file_name(NEW_APPIMAGE));
    }
    #[cfg(windows)]
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_file_name(OLD_EXE));
        let _ = std::fs::remove_file(exe.with_file_name(NEW_EXE));
    }
}

/// The app that `exe` belongs to, if it is where the user keeps it.
#[cfg(any(target_os = "macos", test))]
fn bundle(exe: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().nth(3)?;
    let temporary = app
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation");
    // Opened straight from the DMG, or by macOS from a temporary read-only copy.
    (app.extension()? == "app" && !temporary && !app.starts_with("/Volumes"))
        .then(|| app.to_owned())
}

/// The AppImage this program runs from. It is unpacked to another folder at every start,
/// so this file is what an update replaces and what starts Duckify again.
pub fn appimage() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return appimage_of(&std::env::current_exe().ok()?);
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg(target_os = "linux")]
fn appimage_of(exe: &Path) -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).map(PathBuf::from);
    packed(exe, &set("APPDIR")?, &set("APPIMAGE")?)
}

/// A program that another AppImage started, a terminal for example, has its variables too.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn packed(exe: &Path, unpacked: &Path, appimage: &Path) -> Option<PathBuf> {
    let own = unpacked.is_absolute() && appimage.is_absolute() && exe.starts_with(unpacked);
    own.then(|| appimage.to_owned())
}

#[cfg(any(target_os = "linux", all(test, unix)))]
const NEW_APPIMAGE: &str = ".Duckify-new.AppImage";

/// The running program keeps the old file open until it ends.
#[cfg(target_os = "linux")]
pub(crate) fn install(
    package: &Path,
    _dir: &Path,
    _version: &str,
    permit: &Permit,
) -> Result<(), UpdateError> {
    let app = appimage()
        .ok_or_else(|| UpdateError::Install("this copy of the app cannot be replaced".into()))?;
    replace(&app, package, || permit.replace())
}

/// Puts a copy of `package` in place of `app`, all at once and only if `permitted`.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn replace(
    app: &Path,
    package: &Path,
    permitted: impl FnOnce() -> Result<(), UpdateError>,
) -> Result<(), UpdateError> {
    use std::os::unix::fs::PermissionsExt;
    // In the same folder, so putting it in place is only a rename.
    let new = app.with_file_name(NEW_APPIMAGE);
    let copied = std::fs::metadata(app).and_then(|old| {
        std::fs::copy(package, &new)?;
        let mode = old.permissions().mode() | 0o500;
        std::fs::set_permissions(&new, PermissionsExt::from_mode(mode))?;
        std::fs::File::open(&new)?.sync_all()
    });
    let result = copied
        .map_err(UpdateError::from)
        .and_then(|()| permitted())
        .and_then(|()| Ok(std::fs::rename(&new, app)?));
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

#[cfg(target_os = "macos")]
const NEW_APP: &str = ".Duckify-new.app";

#[cfg(target_os = "macos")]
pub(crate) fn install(
    dmg: &Path,
    dir: &Path,
    _version: &str,
    permit: &Permit,
) -> Result<(), UpdateError> {
    let exe = std::env::current_exe()?;
    let app = bundle(&exe)
        .ok_or_else(|| UpdateError::Install("this copy of the app cannot be replaced".into()))?;
    // In the same folder, so putting it in place is only a rename.
    let new = app.with_file_name(NEW_APP);
    let _ = std::fs::remove_dir_all(&new);
    let result = copy_from_dmg(dmg, &dir.join("mount"), &new, permit).and_then(|()| {
        permit.replace()?;
        let old = app.with_file_name(".Duckify-old.app");
        let _ = std::fs::remove_dir_all(&old);
        swap(&app, &new, &old)?;
        // The running program keeps its open files.
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&new);
    result
}

#[cfg(target_os = "macos")]
fn copy_from_dmg(dmg: &Path, mount: &Path, to: &Path, permit: &Permit) -> Result<(), UpdateError> {
    std::fs::create_dir_all(mount)?;
    let attach = [
        "attach",
        "-nobrowse",
        "-readonly",
        "-noautoopen",
        "-mountpoint",
    ];
    run("/usr/bin/hdiutil", &attach, &[mount, dmg])?;
    let copied = permit
        .go_on()
        .and_then(|()| run("/usr/bin/ditto", &[], &[&mount.join("Duckify.app"), to]));
    if let Err(e) = run("/usr/bin/hdiutil", &["detach", "-force"], &[mount]) {
        tracing::warn!(error = %e, "the update's disk image stays mounted");
    }
    copied?;
    permit.go_on()?;
    run(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict"],
        &[to],
    )
}

#[cfg(target_os = "macos")]
fn run(program: &str, options: &[&str], paths: &[&Path]) -> Result<(), UpdateError> {
    let out = std::process::Command::new(program)
        .args(options)
        .args(paths)
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    Err(UpdateError::Install(format!("{program}: {}", error.trim())))
}

/// Puts `new` in place of `app`, which stays as `old`. If that fails, `app` is as it was.
#[cfg(any(target_os = "macos", windows, test))]
fn swap(app: &Path, new: &Path, old: &Path) -> Result<(), UpdateError> {
    std::fs::rename(app, old)?;
    if let Err(e) = std::fs::rename(new, app) {
        std::fs::rename(old, app)?;
        return Err(e.into());
    }
    Ok(())
}

#[cfg(windows)]
const OLD_EXE: &str = "Duckify.old.exe";
#[cfg(windows)]
const NEW_EXE: &str = "Duckify.new.exe";

/// Next to the program, in the package and where it is installed.
#[cfg(windows)]
const LICENSES: [&str; 2] = ["Duckify-LICENSE.txt", "Duckify-THIRD-PARTY-NOTICES.txt"];

/// A running program cannot be overwritten on Windows, but it can be renamed.
#[cfg(windows)]
pub(crate) fn install(
    zip: &Path,
    _dir: &Path,
    version: &str,
    permit: &Permit,
) -> Result<(), UpdateError> {
    let exe = std::env::current_exe()?;
    let (new, old) = (exe.with_file_name(NEW_EXE), exe.with_file_name(OLD_EXE));
    let _ = std::fs::remove_file(&old);
    let result = unzip(zip, "Duckify.exe", &new)
        .and_then(|()| permit.replace())
        .and_then(|()| swap(&exe, &new, &old));
    let _ = std::fs::remove_file(&new);
    result?;
    for name in LICENSES {
        if let Err(e) = unzip(zip, name, &exe.with_file_name(name)) {
            tracing::warn!(error = %e, name, "the license file was not updated");
        }
    }
    if let Err(e) = crate::registry::set_version(&exe, version) {
        tracing::warn!(error = %e, "Windows' list of apps shows the old version");
    }
    Ok(())
}

/// Takes one file out of the package.
#[cfg(any(windows, test))]
fn unzip(package: &Path, name: &str, to: &Path) -> Result<(), UpdateError> {
    let failed = |e: zip::result::ZipError| UpdateError::Install(e.to_string());
    let mut archive = zip::ZipArchive::new(std::fs::File::open(package)?).map_err(failed)?;
    let mut entry = archive.by_name(name).map_err(failed)?;
    let mut file = std::fs::File::create(to)?;
    std::io::copy(&mut entry, &mut file)?;
    Ok(file.sync_all()?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn install(_: &Path, _: &Path, _: &str, _: &Permit) -> Result<(), UpdateError> {
    Err(UpdateError::Install("not supported on this system".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_an_app_that_can_be_replaced() {
        let app = |p: &str| bundle(Path::new(p));
        assert_eq!(
            app("/Applications/Duckify.app/Contents/MacOS/Duckify"),
            Some("/Applications/Duckify.app".into())
        );
        assert_eq!(
            app("/Volumes/Duckify/Duckify.app/Contents/MacOS/Duckify"),
            None
        );
        assert_eq!(
            app("/private/var/folders/x/AppTranslocation/1/d/Duckify.app/Contents/MacOS/Duckify"),
            None
        );
        assert_eq!(app("/Users/n/duckify/target/debug/duckify"), None);
    }

    #[cfg(unix)]
    #[test]
    fn finds_only_the_appimage_it_runs_from() {
        let of = |exe: &str| {
            packed(
                Path::new(exe),
                Path::new("/tmp/.mount_DuckifAbC"),
                Path::new("/home/n/Duckify.AppImage"),
            )
        };
        assert_eq!(
            of("/tmp/.mount_DuckifAbC/usr/bin/duckify"),
            Some("/home/n/Duckify.AppImage".into())
        );
        assert_eq!(of("/usr/bin/duckify"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_new_appimage_can_be_started() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (app, package) = (dir.path().join("Duckify.AppImage"), dir.path().join("new"));
        std::fs::write(&package, "2").unwrap();
        let yes = || Ok(());
        assert!(replace(&app, &package, yes).is_err(), "there is no old one");

        std::fs::write(&app, "1").unwrap();
        std::fs::set_permissions(&app, PermissionsExt::from_mode(0o755)).unwrap();
        let cancelled = || Err(UpdateError::Cancelled);
        assert!(replace(&app, &package, cancelled).is_err());
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "1");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        replace(&app, &package, yes).unwrap();
        assert_eq!(std::fs::read_to_string(&app).unwrap(), "2");
        let mode = std::fs::metadata(&app).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn swap_replaces_the_app_or_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let (app, new, old) = (path("Duckify.app"), path("new.app"), path("old.app"));
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("version"), "1").unwrap();
        assert!(swap(&app, &new, &old).is_err(), "there is no new one");
        assert_eq!(std::fs::read_to_string(app.join("version")).unwrap(), "1");

        std::fs::create_dir(&new).unwrap();
        std::fs::write(new.join("version"), "2").unwrap();
        swap(&app, &new, &old).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("version")).unwrap(), "2");
        assert_eq!(std::fs::read_to_string(old.join("version")).unwrap(), "1");
        assert!(!new.exists());
    }

    #[test]
    fn takes_the_program_out_of_the_zip() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let (package, exe) = (dir.path().join("a.zip"), dir.path().join("new.exe"));
        let pack = |name: &str| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&package).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(name, options).unwrap();
            zip.write_all(b"program").unwrap();
            zip.finish().unwrap();
        };
        pack("Duckify.exe");
        unzip(&package, "Duckify.exe", &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"program");
        pack("other.exe");
        assert!(unzip(&package, "Duckify.exe", &exe).is_err());
    }

    #[test]
    fn knows_whether_a_folder_can_be_changed() {
        let dir = tempfile::tempdir().unwrap();
        assert!(writable(dir.path()));
        assert!(!writable(&dir.path().join("missing")));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
