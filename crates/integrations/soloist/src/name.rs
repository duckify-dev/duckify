//! Name of this computer's player in Spotify's device list.

use std::sync::OnceLock;

/// A longer one may not fit where devices on the network are announced (one DNS label).
const MAX_BYTES: usize = 63;

/// The name the user chose, or one with the computer's name in it, so that computers are
/// told apart: "Duckify - Nikola's MacBook Air". Only "Duckify" when the computer has no
/// name. It may hold the user's name: keep it out of logs.
pub fn device_name(chosen: Option<&str>) -> String {
    let chosen = chosen.map(tidy).filter(|n| !n.is_empty());
    chosen.unwrap_or_else(|| {
        // Another name of the computer is used from the next start.
        static DEFAULT: OnceLock<String> = OnceLock::new();
        let default = || with_computer(computer().as_deref());
        DEFAULT.get_or_init(default).clone()
    })
}

fn with_computer(computer: Option<&str>) -> String {
    let computer = tidy(computer.unwrap_or_default());
    if computer.is_empty() {
        return crate::PRODUCT.into();
    }
    tidy(&format!("{} - {computer}", crate::PRODUCT))
}

fn tidy(name: &str) -> String {
    let visible: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = visible.split_whitespace().collect();
    // A dash in front would make it an option for Soloist.
    let joined = words.join(" ");
    let mut name = joined.trim_start_matches(['-', ' ']).to_owned();
    while name.len() > MAX_BYTES {
        name.pop();
    }
    name.truncate(name.trim_end().len());
    name
}

/// The name from System Settings, not the one on the network.
#[cfg(target_os = "macos")]
// Deprecated for its network addresses; for the name it still works and needs no unsafe code.
#[allow(deprecated)]
fn computer() -> Option<String> {
    let name = objc2_foundation::NSHost::currentHost().localizedName()?;
    Some(name.to_string())
}

#[cfg(target_os = "linux")]
fn computer() -> Option<String> {
    let info = std::fs::read_to_string("/etc/machine-info").unwrap_or_default();
    pretty_hostname(&info).or_else(host)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn computer() -> Option<String> {
    host()
}

#[cfg(not(target_os = "macos"))]
fn host() -> Option<String> {
    short_host(&gethostname::gethostname().to_string_lossy())
}

/// Without the domain. "localhost" is what a computer without a name has.
#[cfg(any(not(target_os = "macos"), test))]
fn short_host(host: &str) -> Option<String> {
    let name = host.split('.').next().unwrap_or_default();
    (!name.is_empty() && name != "localhost").then(|| name.to_owned())
}

/// What the user called the computer in the system's settings, if anything.
#[cfg(any(target_os = "linux", test))]
fn pretty_hostname(machine_info: &str) -> Option<String> {
    let value = machine_info
        .lines()
        .find_map(|l| l.trim().strip_prefix("PRETTY_HOSTNAME="))?;
    let quoted = ['"', '\'']
        .iter()
        .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q));
    let mut name = String::new();
    let mut chars = quoted.unwrap_or(value).chars();
    while let Some(c) = chars.next() {
        name.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    (!name.trim().is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computer_is_in_the_name() {
        let name = |c| with_computer(Some(c));
        assert_eq!(name("Nikola’s MacBook"), "Duckify - Nikola’s MacBook");
        assert_eq!(name("  a\n\tb\0 "), "Duckify - a b");
        assert_eq!(name(" \n"), "Duckify");
        assert_eq!(with_computer(None), "Duckify");
    }

    #[test]
    fn chosen_name_replaces_the_whole_default() {
        assert_eq!(device_name(Some(" Living  room\n")), "Living room");
        assert_eq!(device_name(Some("--pair")), "pair");
        assert_eq!(device_name(Some(" - ")), device_name(None));
        assert!(device_name(None).starts_with("Duckify"));
    }

    #[test]
    fn long_name_is_cut_between_characters() {
        let name = with_computer(Some(&"ž🦆".repeat(40)));
        assert!(name.len() <= MAX_BYTES && name.len() > MAX_BYTES - 4);
        assert!(name.starts_with("Duckify - ž🦆ž"));
        let spaced = format!("{} b", "a".repeat(52));
        assert!(with_computer(Some(&spaced)).ends_with('a'));
    }

    #[test]
    fn host_name_is_short_and_not_localhost() {
        assert_eq!(short_host("DESKTOP-1A").as_deref(), Some("DESKTOP-1A"));
        assert_eq!(
            short_host("nikola-pc.home.lan").as_deref(),
            Some("nikola-pc")
        );
        assert_eq!(short_host("localhost.localdomain"), None);
        assert_eq!(short_host(""), None);
    }

    #[test]
    fn pretty_hostname_is_unquoted() {
        let of = |v: &str| pretty_hostname(&format!("CHASSIS=vm\nPRETTY_HOSTNAME={v}\n"));
        assert_eq!(of("\"Nikola's PC\"").as_deref(), Some("Nikola's PC"));
        assert_eq!(
            of(r#""The \"big\" one""#).as_deref(),
            Some("The \"big\" one")
        );
        assert_eq!(of("plain").as_deref(), Some("plain"));
        assert_eq!(of("\"\""), None);
        assert_eq!(pretty_hostname("CHASSIS=vm"), None);
    }
}
