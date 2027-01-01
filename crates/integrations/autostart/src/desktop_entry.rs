//! The file in the user's `autostart` folder. Every Linux desktop reads it when the user
//! signs in.

use crate::State;
use std::io;
use std::path::{Path, PathBuf};

const TEMPLATE: &str = "[Desktop Entry]
Type=Application
Name=Duckify
Icon=duckify
Terminal=false
Exec={command}
";

pub(crate) fn file(config: &Path) -> PathBuf {
    config.join("autostart/duckify.desktop")
}

pub(crate) fn write(file: &Path, program: &Path, argument: &str) -> io::Result<()> {
    let program = program
        .to_str()
        .filter(|p| !p.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other("the path of the program is not valid text"))?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let command = format!("\"{}\" {argument}", escape(program));
    std::fs::write(file, TEMPLATE.replace("{command}", &command))
}

pub(crate) fn remove(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Desktops leave the file there when the user turns it off in their settings.
pub(crate) fn state(file: &Path) -> State {
    let Ok(text) = std::fs::read_to_string(file) else {
        return State::Off;
    };
    let off = |line: &str| {
        line.split_once('=').is_some_and(|(key, value)| {
            matches!(
                (key.trim(), value.trim()),
                ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false")
            )
        })
    };
    if text.lines().any(off) {
        State::Blocked
    } else {
        State::On
    }
}

/// The program a file written by [`write`] starts.
pub(crate) fn program(file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    let command = text.lines().find_map(|l| l.strip_prefix("Exec=\""))?;
    // The argument after it has no quotes.
    let (program, _) = command.rsplit_once('"')?;
    Some(unescape(program).into())
}

/// The characters with a meaning inside quotes get a backslash. The file itself reads
/// backslashes once more, so each one is doubled.
const SPECIAL: [(&str, &str); 5] = [
    ("\\", "\\\\\\\\"),
    ("\"", "\\\\\""),
    ("`", "\\\\`"),
    ("$", "\\\\$"),
    ("%", "%%"),
];

fn escape(s: &str) -> String {
    SPECIAL
        .iter()
        .fold(s.to_owned(), |s, (c, e)| s.replace(c, e))
}

fn unescape(s: &str) -> String {
    let mut text = String::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let special = SPECIAL.iter().find(|(_, e)| rest.starts_with(e));
        match special {
            Some((c, e)) => {
                text.push_str(c);
                rest = &rest[e.len()..];
            }
            None => {
                text.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_reads_and_removes_the_file() {
        let config = tempfile::tempdir().unwrap();
        let file = file(config.path());
        assert_eq!((state(&file), program(&file)), (State::Off, None));
        remove(&file).unwrap();

        for app in [
            "/usr/bin/duckify",
            r#"/home/n/Moje stvari/100% "$HOME" `a` \b/Duckify.AppImage"#,
        ] {
            write(&file, Path::new(app), "--background").unwrap();
            assert_eq!(state(&file), State::On);
            assert_eq!(program(&file).as_deref(), Some(Path::new(app)));
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains(r#"100%% \\"\\$HOME\\" \\`a\\` \\\\b/Duckify.AppImage" --background"#)
        );

        remove(&file).unwrap();
        assert_eq!(state(&file), State::Off);
    }

    #[test]
    fn follows_the_choice_made_in_the_settings_of_the_desktop() {
        let config = tempfile::tempdir().unwrap();
        let file = file(config.path());
        for line in ["X-GNOME-Autostart-enabled=false", "Hidden=true"] {
            write(&file, Path::new("/usr/bin/duckify"), "--background").unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            std::fs::write(&file, format!("{text}{line}\n")).unwrap();
            assert_eq!(state(&file), State::Blocked);
        }
    }
}
