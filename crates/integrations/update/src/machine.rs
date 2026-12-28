//! The computer that Duckify runs on, which can differ from the one it was built for.

#![allow(unsafe_code)]

use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};

/// Also `true` for an x64 build, which Windows on ARM runs through emulation.
pub(crate) fn is_arm64() -> bool {
    let (mut process, mut machine) = (0, 0);
    // SAFETY: the handle needs no closing and both pointers are valid for the call.
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut machine) };
    ok != 0 && machine == IMAGE_FILE_MACHINE_ARM64
}

#[cfg(test)]
mod tests {
    #[test]
    fn knows_the_real_computer() {
        // Set on GitHub's runners.
        if let Ok(arch) = std::env::var("RUNNER_ARCH") {
            assert_eq!(super::is_arm64(), arch == "ARM64");
        }
    }
}
