//! Keeps Duckify away from Vulkan drivers that leave its window black or end the program.

use std::path::Path;

/// Where Vulkan looks for its drivers, in its newer and older versions.
const DRIVER_LISTS: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];
/// Drivers that Vulkan leaves out, by the names of their files.
const DISABLED: &str = "VK_LOADER_DRIVERS_DISABLE";

/// GPUI takes Vulkan where there is any, and OpenGL otherwise. What the user has set
/// themselves stays.
///
/// Only at the very start, while there is one thread.
pub(crate) fn avoid_broken_vulkan() {
    let set = |name: &str| std::env::var_os(name).is_some();
    if DRIVER_LISTS.iter().any(|n| set(n)) {
        return;
    }
    // Mesa's driver for virtual machines (Venus) ends the whole program when the graphics
    // of the host stop answering, as they do in UTM. OpenGL has its own driver there.
    if !set(DISABLED) {
        set_var(DISABLED, "*virtio*");
    }
    // Without a graphics card both Vulkan and OpenGL draw in software. In older Mesa
    // (Ubuntu 22.04, Debian 12) that Vulkan sends X11 pictures of the wrong depth for
    // GPUI's windows, and nothing is shown.
    let x11 = std::env::var_os("WAYLAND_DISPLAY")
        .unwrap_or_default()
        .is_empty();
    if x11 && !has_card(Path::new("/dev")) {
        for name in DRIVER_LISTS {
            set_var(name, "/nonexistent");
        }
    }
}

#[allow(unsafe_code)]
fn set_var(name: &str, value: &str) {
    // SAFETY: no other thread runs yet, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var(name, value) };
}

fn has_card(dev: &Path) -> bool {
    // NVIDIA's own driver may come without the first one.
    let renders = std::fs::read_dir(dev.join("dri")).is_ok_and(|cards| {
        cards
            .flatten()
            .any(|c| c.file_name().to_string_lossy().starts_with("renderD"))
    });
    renders || dev.join("nvidiactl").exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_alone_is_no_graphics_card() {
        let dev = tempfile::tempdir().unwrap();
        assert!(!has_card(dev.path()));
        let dri = dev.path().join("dri");
        std::fs::create_dir(&dri).unwrap();
        std::fs::write(dri.join("card0"), "").unwrap();
        assert!(!has_card(dev.path()));
        std::fs::write(dri.join("renderD128"), "").unwrap();
        assert!(has_card(dev.path()));
    }

    #[test]
    fn nvidia_without_the_common_interface_counts() {
        let dev = tempfile::tempdir().unwrap();
        std::fs::write(dev.path().join("nvidiactl"), "").unwrap();
        assert!(has_card(dev.path()));
    }
}
