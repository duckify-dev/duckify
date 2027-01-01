//! Keeps the window from staying black on computers without a graphics card.

use std::path::Path;

/// Where Vulkan looks for its drivers, in its newer and older versions.
const DRIVER_LISTS: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];

/// Without a graphics card, in a virtual machine for example, both Vulkan and OpenGL draw
/// in software, and GPUI takes Vulkan. In older Mesa (Ubuntu 22.04, Debian 12) that one
/// sends X11 pictures of the wrong depth for GPUI's windows, and nothing is shown. OpenGL
/// works there, so Vulkan is told that it has no drivers.
///
/// Only at the very start, while there is one thread.
pub(crate) fn avoid_software_vulkan() {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY") || DRIVER_LISTS.iter().any(|n| set(n)) || has_card(Path::new("/dev"))
    {
        return;
    }
    for name in DRIVER_LISTS {
        // SAFETY: no other thread runs yet, so nothing reads the environment meanwhile.
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var(name, "/nonexistent");
        }
    }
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
