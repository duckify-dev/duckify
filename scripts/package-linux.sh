#!/bin/bash
# Build the Linux packages: an AppImage, which is one file that runs on any distribution
# and updates itself, and a .deb for Ubuntu, Debian and the ones made from them.
#
#   DUCKIFY_RELEASE_TAG   for the file names and the version (default: local, and the
#                         version from Cargo.toml)
#   DUCKIFY_LINUX_TARGET  Rust target, to build for another kind of processor; needs a
#                         cross compiler and that processor's libraries
#
# Runs on Ubuntu or Debian. The packages need at least the glibc of the system they are
# built on, so releases are built on Ubuntu 22.04 (.github/workflows/linux-package.yml).
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
tag="${DUCKIFY_RELEASE_TAG:-local}"
target="${DUCKIFY_LINUX_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"

# The AppImage runtime, the small program at the start of the file. Its license is in
# packaging/licenses/appimage-runtime.txt.
runtime_tag=20251108
case "$target" in
    x86_64-unknown-linux-gnu)
        arch=x64 deb_arch=amd64 libraries=/usr/lib/x86_64-linux-gnu runtime=runtime-x86_64
        runtime_sha256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    aarch64-unknown-linux-gnu)
        arch=arm64 deb_arch=arm64 libraries=/usr/lib/aarch64-linux-gnu runtime=runtime-aarch64
        runtime_sha256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *)
        echo "No Linux package for $target" >&2
        exit 2
        ;;
esac

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
[ "$tag" = local ] || version="${tag#v}"
out="$root/target/release"
name="$out/Duckify-$tag-linux-$arch"
work="$root/target/linux-package/$arch"

(cd "$root" && cargo build --release --target "$target" -p duckify)
program="$root/target/$target/release/duckify"
rm -rf "$work"
mkdir -p "$out" "$work"
"$root/scripts/third-party-notices.py" "$work/THIRD-PARTY-NOTICES.txt"

# What both packages have.
files() {
    local to="$1/usr"
    install -Dm755 "$program" "$to/bin/duckify"
    install -Dm644 "$root/packaging/linux/duckify.desktop" "$to/share/applications/duckify.desktop"
    install -Dm644 "$root/packaging/linux/dev.duckify.app.metainfo.xml" \
        "$to/share/metainfo/dev.duckify.app.metainfo.xml"
    install -Dm644 "$root/packaging/icons/duckify.svg" \
        "$to/share/icons/hicolor/scalable/apps/duckify.svg"
    install -Dm644 "$root/packaging/icons/duckify-256.png" \
        "$to/share/icons/hicolor/256x256/apps/duckify.png"
    install -Dm644 "$root/LICENSE" "$to/share/doc/duckify/LICENSE.txt"
    install -Dm644 "$work/THIRD-PARTY-NOTICES.txt" "$to/share/doc/duckify/THIRD-PARTY-NOTICES.txt"
}

# --- .deb

deb="$work/deb"
files "$deb"
# Lets Duckify ask for the password when it updates itself.
install -Dm644 "$root/packaging/linux/dev.duckify.app.policy" \
    "$deb/usr/share/polkit-1/actions/dev.duckify.app.policy"
cat > "$deb/usr/share/doc/duckify/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Duckify
Source: https://github.com/duckify-dev/duckify
Comment: LICENSE.txt in this folder has the whole license, and THIRD-PARTY-NOTICES.txt
 the licenses of the libraries that Duckify is built from.

Files: *
Copyright: 2026 Nikola Nedeljkovic
License: GPL-3
 On Debian systems, the text of the GNU General Public License, version 3, is in
 /usr/share/common-licenses/GPL-3.
EOF
# 1.0.0~beta is older than 1.0.0; with a dash it would be newer.
deb_version=$(echo "$version" | sed 's/-/~/')
glibc=$(readelf -V "$program" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -n 1)
mkdir "$deb/DEBIAN"
(cd "$deb" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
# The graphics libraries are looked for only when Duckify starts: it draws with Vulkan, or
# with OpenGL where there is none.
cat > "$deb/DEBIAN/control" <<EOF
Package: duckify
Version: $deb_version
Architecture: $deb_arch
Maintainer: Nikola Nedeljkovic <nikola04@users.noreply.github.com>
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: libasound2 (>= 1.0.16), libc6 (>= $glibc), libgcc-s1, libxcb1, libxcb-xkb1, libxkbcommon0, libxkbcommon-x11-0
Recommends: libegl1, libgl1-mesa-dri, libvulkan1, libwayland-client0, mesa-vulkan-drivers, pkexec | policykit-1, xdg-desktop-portal, xdg-utils
Suggests: gnome-keyring
Section: sound
Priority: optional
Homepage: https://duckify.dev
Description: Spotify client that stays out of your way
 Music plays directly on your computer, through the built-in player or Spotify
 Soloist, with your library, the queue, lyrics, an equalizer and crossfade.
 .
 You need Spotify Premium and your own free Spotify API key. Duckify is not
 affiliated with, endorsed by or sponsored by Spotify.
EOF
# xz, because older Debian cannot open the newer default.
dpkg-deb --root-owner-group -Zxz --build "$deb" "$name.deb"

# --- AppImage

app="$work/AppDir"
files "$app"
# Not on every system: nothing else needs them on a desktop without GNOME or Qt. The
# rest is either everywhere or has to match the system, like ALSA and the drivers.
mkdir "$app/usr/lib"
for library in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    cp -L "$libraries/$library" "$app/usr/lib/"
done
for package in libxkbcommon0 libxkbcommon-x11-0 libxcb-xkb1; do
    install -Dm644 "/usr/share/doc/$package/copyright" \
        "$app/usr/share/doc/duckify/$package.txt"
done
install -Dm644 "$root/packaging/licenses/appimage-runtime.txt" \
    "$app/usr/share/doc/duckify/appimage-runtime.txt"
# The older kind of path, because these libraries also need each other.
patchelf --force-rpath --set-rpath '$ORIGIN/../lib' "$app/usr/bin/duckify"
ln -s usr/bin/duckify "$app/AppRun"
ln -s usr/share/applications/duckify.desktop "$app/duckify.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/duckify.png "$app/duckify.png"
ln -s duckify.png "$app/.DirIcon"
curl --fail --silent --show-error --location --retry 3 --output "$work/runtime" \
    "https://github.com/AppImage/type2-runtime/releases/download/$runtime_tag/$runtime"
echo "$runtime_sha256  $work/runtime" | sha256sum --check --quiet
mksquashfs "$app" "$work/squashfs" -root-owned -noappend -comp zstd -Xcompression-level 19 \
    -b 1M -quiet -no-progress
cat "$work/runtime" "$work/squashfs" > "$name.AppImage"
chmod 755 "$name.AppImage"

echo "$name.deb"
echo "$name.AppImage"
