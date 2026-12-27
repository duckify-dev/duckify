//! What Windows keeps about a program that starts with it.

use std::path::{Path, PathBuf};

/// Quoted, because the path may have spaces.
pub(crate) fn command(program: &Path, argument: &str) -> Option<String> {
    Some(format!("\"{}\" {argument}", program.to_str()?))
}

pub(crate) fn program(command: &str) -> Option<PathBuf> {
    let (program, _) = command.strip_prefix('"')?.split_once('"')?;
    Some(program.into())
}

/// Task Manager and Settings > Apps > Startup write an odd first byte for "off". Without
/// the value, the program starts.
pub(crate) fn turned_off(approved: Option<&[u8]>) -> bool {
    approved.and_then(<[u8]>::first).is_some_and(|b| b & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_gives_the_program_back() {
        let exe = Path::new(r"C:\Users\Petar Petrović\Programs\Duckify\Duckify.exe");
        let command = command(exe, "--background").unwrap();
        assert!(command.ends_with(r#"Duckify.exe" --background"#));
        assert_eq!(program(&command).as_deref(), Some(exe));
        assert_eq!(program(r"C:\Duckify.exe"), None);
    }

    #[test]
    fn reads_the_choice_made_in_task_manager() {
        assert!(!turned_off(None));
        assert!(!turned_off(Some(&[2, 0, 0, 0])));
        assert!(!turned_off(Some(&[6, 0, 0, 0])));
        assert!(turned_off(Some(&[3, 0, 0, 0, 9, 9])));
        assert!(turned_off(Some(&[7, 0, 0, 0])));
    }
}
