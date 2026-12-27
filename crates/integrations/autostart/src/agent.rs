//! The launch agent's file. macOS reads it when the user signs in.

use std::io;
use std::path::{Path, PathBuf};

pub(crate) const LABEL: &str = "dev.duckify.app.login";

/// `Interactive`: macOS otherwise gives the process less of the CPU, and music needs it.
const TEMPLATE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>AssociatedBundleIdentifiers</key>
	<string>dev.duckify.app</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		<string>{argument}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#;

pub(crate) fn file(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

pub(crate) fn write(file: &Path, program: &Path, argument: &str) -> io::Result<()> {
    let program = program
        .to_str()
        .ok_or_else(|| io::Error::other("the path of the program is not valid text"))?;
    let text = TEMPLATE
        .replace("{label}", LABEL)
        .replace("{argument}", &escape(argument))
        // Last, so nothing in the path is taken for a placeholder.
        .replace("{program}", &escape(program));
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, text)
}

pub(crate) fn remove(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The program a file written by [`write`] starts.
pub(crate) fn program(file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file).ok()?;
    let (_, arguments) = text.split_once("<key>ProgramArguments</key>")?;
    let (_, rest) = arguments.split_once("<string>")?;
    let (program, _) = rest.split_once("</string>")?;
    Some(unescape(program).into())
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_reads_and_removes_the_file() {
        let home = tempfile::tempdir().unwrap();
        let file = file(home.path());
        assert_eq!(program(&file), None);
        remove(&file).unwrap();

        let app = Path::new("/Users/n/A & <B> {argument}/Duckify.app/Contents/MacOS/Duckify");
        write(&file, app, "--background").unwrap();
        assert_eq!(program(&file).as_deref(), Some(app));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("<string>--background</string>"));
        assert!(text.contains("A &amp; &lt;B&gt;"));

        remove(&file).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn a_damaged_file_starts_no_known_program() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("a.plist");
        std::fs::write(&file, "<plist>").unwrap();
        assert_eq!(program(&file), None);
    }
}
