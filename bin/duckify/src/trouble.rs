//! What the user sees, and what the log keeps, when Duckify cannot start or panics. The
//! Windows build has no console, so without this it would just not be there.

use duckify_i18n::{t, tf};

/// Panics go to the log too, with the place they come from.
pub fn log_panics() {
    let standard = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        tracing::error!(thread = thread.name(), %backtrace, "{info}");
        standard(info);
    }));
}

/// Writes down why Duckify did not start, and also says it on the screen if `show`.
pub fn not_started(error: &anyhow::Error, show: bool) {
    let error = format!("{error:#}");
    tracing::error!(%error, "Duckify did not start");
    if show {
        alert(&t("start.failed"), &text(&error));
    }
}

fn text(error: &str) -> String {
    match crate::logging::log_file() {
        Some(log) => tf(
            "start.failed_log",
            &[("error", &error), ("log", &log.display())],
        ),
        None => error.to_owned(),
    }
}

/// Waits until the user closes it.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn alert(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (title, text) = (wide(title), wide(text));
    // Both strings end with a NUL and live until the call returns.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Waits until the user closes it.
#[cfg(target_os = "macos")]
fn alert(title: &str, text: &str) {
    // The texts are arguments, so nothing in them is read as a script.
    const SCRIPT: &str = "on run argv
display alert (item 1 of argv) message (item 2 of argv) as critical
end run";
    let shown = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", SCRIPT, title, text])
        .output();
    if let Err(e) = shown {
        tracing::warn!(error = %e, "alert not shown");
    }
}

/// A program that cannot open a window leaves that to one of these, or at least to a
/// notification. Waits until the user closes it.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn alert(title: &str, text: &str) {
    eprintln!("{title}\n{text}");
    let tries: [(&str, &[&str]); 4] = [
        (
            "zenity",
            &["--error", "--no-markup", "--title", title, "--text", text],
        ),
        ("kdialog", &["--title", title, "--error", text]),
        (
            "notify-send",
            &["--app-name=Duckify", "--urgency=critical", title, text],
        ),
        ("xmessage", &["-center", text]),
    ];
    for (program, args) in tries {
        let shown = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        // 1 is how a dialog ends when it is closed without its button.
        if shown.is_ok_and(|s| matches!(s.code(), Some(0 | 1))) {
            return;
        }
    }
    tracing::warn!("alert not shown");
}
