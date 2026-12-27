//! Windows: the user's `Run` key, and what Task Manager says about it.

#![allow(unsafe_code)]

use crate::{run_value, State};
use std::io;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

/// The uninstaller removes the same values (`packaging/windows/duckify.iss`).
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
#[cfg(not(test))]
const NAME: &str = "Duckify";
#[cfg(test)]
const NAME: &str = "Duckify test";

pub(crate) fn state() -> State {
    if read(RUN, RRF_RT_REG_SZ).is_none() {
        State::Off
    } else if run_value::turned_off(read(APPROVED, RRF_RT_REG_BINARY).as_deref()) {
        State::Blocked
    } else {
        State::On
    }
}

pub(crate) fn program() -> Option<PathBuf> {
    let bytes = read(RUN, RRF_RT_REG_SZ)?;
    let text: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|c| *c != 0)
        .collect();
    run_value::program(&String::from_utf16_lossy(&text))
}

pub(crate) fn write(program: &Path, argument: &str) -> io::Result<()> {
    let command = run_value::command(program, argument)
        .ok_or_else(|| io::Error::other("the path of the program is not valid text"))?;
    let (key, name, value) = (wide(RUN), wide(NAME), wide(&command));
    let bytes = std::mem::size_of_val(value.as_slice()) as u32;
    // SAFETY: the strings end with NUL and `bytes` is the size of `value`.
    result(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            bytes,
        )
    })
}

/// Also takes back a "no" from Task Manager: the user has just said yes.
pub(crate) fn turn_on(program: &Path, argument: &str) -> io::Result<()> {
    write(program, argument)?;
    delete(APPROVED)
}

pub(crate) fn turn_off() -> io::Result<()> {
    delete(RUN)?;
    delete(APPROVED)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn result(code: u32) -> io::Result<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}

fn read(key: &str, kind: u32) -> Option<Vec<u8>> {
    let (key, name) = (wide(key), wide(NAME));
    let get = |value: *mut u8, bytes: &mut u32| {
        // SAFETY: the strings end with NUL; `value` is null or has room for `bytes`.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                std::ptr::null_mut(),
                value.cast(),
                bytes,
            )
        }
    };
    let mut bytes = 0;
    if get(std::ptr::null_mut(), &mut bytes) != ERROR_SUCCESS {
        return None;
    }
    let mut value = vec![0u8; bytes as usize];
    if get(value.as_mut_ptr(), &mut bytes) != ERROR_SUCCESS {
        return None;
    }
    value.truncate(bytes as usize);
    Some(value)
}

fn delete(key: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(NAME));
    // SAFETY: the strings end with NUL.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        code => result(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::REG_BINARY;

    /// As Task Manager does it.
    fn turn_off_outside() {
        let (key, name, value) = (wide(APPROVED), wide(NAME), [3u8, 0, 0, 0]);
        // SAFETY: the strings end with NUL and the size is that of `value`.
        result(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_BINARY,
                value.as_ptr().cast(),
                4,
            )
        })
        .unwrap();
    }

    #[test]
    fn turns_on_and_off_and_follows_task_manager() {
        turn_off().unwrap();
        assert_eq!(state(), State::Off);
        assert_eq!(program(), None);

        let exe = Path::new(r"C:\Users\Petar Petrović\Duckify.exe");
        turn_on(exe, "--background").unwrap();
        assert_eq!(state(), State::On);
        assert_eq!(program().as_deref(), Some(exe));

        turn_off_outside();
        assert_eq!(state(), State::Blocked);
        turn_on(exe, "--background").unwrap();
        assert_eq!(state(), State::On);

        turn_off_outside();
        turn_off().unwrap();
        assert_eq!(state(), State::Off);
        assert_eq!(read(APPROVED, RRF_RT_REG_BINARY), None);
    }
}
