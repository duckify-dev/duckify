//! Keeps Duckify away from graphics drivers that leave its window black, draw the wrong
//! pictures or end the program.

use std::path::{Path, PathBuf};

/// Where Vulkan looks for its drivers, in its newer and older versions.
const DRIVER_LISTS: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];
/// Drivers that Vulkan leaves out, by the names of their files.
const DISABLED: &str = "VK_LOADER_DRIVERS_DISABLE";
/// Makes OpenGL draw in software.
const SOFTWARE: &str = "LIBGL_ALWAYS_SOFTWARE";

/// GPUI takes Vulkan where there is any, and OpenGL otherwise. What the user has set
/// themselves stays.
///
/// Only at the very start, while there is one thread.
pub(crate) fn avoid_broken_drivers() {
    let set = |name: &str| std::env::var_os(name).is_some();
    if DRIVER_LISTS.iter().any(|n| set(n)) {
        return;
    }
    // Mesa's driver for virtual machines (Venus) ends the whole program when the graphics
    // of the host stop answering, as they do in UTM.
    if !set(DISABLED) {
        set_var(DISABLED, "*virtio*");
    }
    // The OpenGL one draws every small cover with the picture of the first, also in UTM.
    let software = !set(SOFTWARE) && is_virtual(Path::new("/sys/class/drm"));
    if software {
        set_var(SOFTWARE, "1");
    }
    // Without a graphics card both Vulkan and OpenGL draw in software. In older Mesa
    // (Ubuntu 22.04, Debian 12) that Vulkan sends X11 pictures of the wrong depth for
    // GPUI's windows, and nothing is shown.
    let x11 = std::env::var_os("WAYLAND_DISPLAY")
        .unwrap_or_default()
        .is_empty();
    if x11 && (software || !has_card(Path::new("/dev"))) {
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

/// Whether every graphics card is the one that QEMU, and UTM with it, gives a virtual
/// machine.
fn is_virtual(drm: &Path) -> bool {
    let Ok(cards) = std::fs::read_dir(drm) else {
        return false;
    };
    let mut drivers = cards
        .flatten()
        .filter_map(|card| std::fs::read_link(card.path().join("device/driver")).ok())
        .peekable();
    // The card itself or the slot it is in: virtio_gpu, virtio-pci.
    let virtio = |driver: PathBuf| {
        let name = driver.file_name().unwrap_or_default();
        name.to_string_lossy().starts_with("virtio")
    };
    drivers.peek().is_some() && drivers.all(virtio)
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
    fn a_virtual_card_counts_only_when_it_is_alone() {
        let dir = tempfile::tempdir().unwrap();
        let drm = dir.path().join("drm");
        let add = |card: &str, driver: &str| {
            let device = drm.join(card).join("device");
            std::fs::create_dir_all(&device).unwrap();
            let driver = Path::new("../../../../bus/drivers").join(driver);
            std::os::unix::fs::symlink(driver, device.join("driver")).unwrap();
        };
        assert!(!is_virtual(&drm));
        std::fs::create_dir_all(drm.join("card0-Virtual-1/device")).unwrap();
        assert!(!is_virtual(&drm));
        add("card0", "virtio-pci");
        add("renderD128", "virtio_gpu");
        assert!(is_virtual(&drm));
        add("card1", "amdgpu");
        assert!(!is_virtual(&drm));
    }

    #[test]
    fn nvidia_without_the_common_interface_counts() {
        let dev = tempfile::tempdir().unwrap();
        std::fs::write(dev.path().join("nvidiactl"), "").unwrap();
        assert!(has_card(dev.path()));
    }
}
