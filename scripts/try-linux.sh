#!/bin/sh
# Install the Linux packages on this computer and start each of them in demo mode on a
# screen that is only in memory. Made for a clean container; needs root.
#
#   try-linux.sh PACKAGES SCREENSHOTS
set -eu

packages=$1
shots=$2
export DEBIAN_FRONTEND=noninteractive
mkdir -p "$shots"

apt-get update -qq
apt-get install --yes --no-install-recommends dbus xauth xvfb imagemagick procps >/dev/null
# As a user would: with what the package itself asks for, and nothing else.
apt-get install --yes "$(realpath "$packages"/*.deb)"

# Starts the app, takes a picture and ends it.
try() {
    name=$1
    shift
    echo "--- $name"
    export HOME="$PWD/home-$name"
    XDG_RUNTIME_DIR="$HOME/run"
    export XDG_RUNTIME_DIR
    mkdir -p -m 700 "$HOME" "$XDG_RUNTIME_DIR"
    dbus-run-session -- xvfb-run --auto-servernum --server-args="-screen 0 1440x900x24" sh -c '
        shot=$1
        shift
        "$@" --demo --no-audio --verbose &
        app=$!
        sleep 15
        import -window root "$shot"
        kill -0 "$app" || { echo "Duckify stopped" >&2; exit 1; }
        kill "$app"
    ' sh "$shots/$name.png" "$@"
    colors=$(identify -format %k "$shots/$name.png")
    echo "$colors colors"
    # An empty screen has one.
    [ "$colors" -gt 50 ]
}

try deb duckify
# No Vulkan, only OpenGL.
try deb-opengl env VK_DRIVER_FILES=/nonexistent VK_ICD_FILENAMES=/nonexistent duckify

# From the package: container images are set up to leave out what is in /usr/share/doc.
for file in LICENSE.txt THIRD-PARTY-NOTICES.txt; do
    size=$(dpkg-deb --fsys-tarfile "$packages"/*.deb | tar -xO "./usr/share/doc/duckify/$file" | wc -c)
    [ "$size" -gt 10000 ]
done
# The libraries stay, as on a system that has no package of Duckify.
apt-get remove --yes duckify >/dev/null
[ ! -e /usr/bin/duckify ]

# A container has no FUSE, so the file unpacks itself instead.
chmod +x "$packages"/*.AppImage
try appimage "$(realpath "$packages"/*.AppImage)" --appimage-extract-and-run
