#!/usr/bin/env bash
# Builds Harmony-<version>-x86_64.AppImage.
#
# Runs as root inside Ubuntu 24.04, the oldest supported base (glibc 2.39,
# GStreamer 1.24, GTK 4.14): the AppImage then runs on Ubuntu 24.04+ /
# Zorin OS 18+, Fedora 40+, Debian 13, Arch… Start it through
# build-rootless.sh (no root, no Docker) or the Dockerfile next to it.
#
#   SRC  repository (default /src)    OUT  result directory (default /out)
#   WORK build cache (default /build)
#
# Bundled: GStreamer with only the plugins Harmony uses, GTK 4 and
# libadwaita, and cloudflared (so whoever shares needs nothing installed).
# Taken from the host system instead: glibc, the graphics stack (Mesa/NVIDIA,
# libdrm, libva: newer drivers may not load in an older libva) and
# libpipewire, which must match the running PipeWire. Without libva on the
# host the `va` plugin just does not load and x264/avdec take over. The
# AppImage runtime is the static one: no libfuse2 needed (Ubuntu 24.04 lacks
# it).
set -euo pipefail

SRC=${SRC:-/src}
OUT=${OUT:-/out}
WORK=${WORK:-/build}

CLOUDFLARED_VERSION=2026.12.0
CLOUDFLARED_SHA256=55a73f40dfac9bee4a3bde83d8e8ff9364ba35816c4921adca949dc4fb9ba3ef  # release notes
# Every tool has a fixed version and its SHA-256 (checked against the
# digest GitHub publishes for the release asset): a changed file stops the
# build instead of building Harmony.
LINUXDEPLOY_VERSION=1-alpha-20251107-1
LINUXDEPLOY_SHA256=c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d
APPIMAGETOOL_VERSION=1.9.1
APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_VERSION=20251108
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
GST_PLUGIN_COMMIT=432af639725bc8b99df12351e86bb2e8a6b3585f
GST_PLUGIN_SHA256=d1cf90701047aa9583c274bb66dd82db352255374fbfb8f3c4c89a05fe23bce0
GTK_PLUGIN_COMMIT=7a3fbc31a9e5075073ff8790f26effbac5f84453
GTK_PLUGIN_SHA256=b0f4cbc684a0103a9651f0955b635eaea0096b3a66c0f5a2c2aa337960375171

# GStreamer plugins (libgst<name>.so) Harmony uses. All of -bad, -ugly and
# libav would triple the size and drag in dozens of unrelated libraries.
# `harmony --check` lists what the result really has.
GST_PLUGINS=(
  coreelements                                   # queue, tee, capsfilter, fakesink
  app                                            # appsrc/appsink: webrtcbin's data channels (chat)
  audioconvert audioresample audiotestsrc audiomixer volume opus
  videoconvertscale videorate videotestsrc pbtypes
  rtp rtpmanager level autodetect wavparse       # -good
  webrtc dtls srtp sctp videoparsersbad debugutilsbad  # -bad
  x264                                           # -ugly
  libav                                          # avdec_h264 (software decoding)
  nice pipewire
  playback typefindfunctions isomp4 matroska audioparsers pulseaudio  # videos in the chat
)
# Wanted, but Harmony runs without them (fallbacks or features turned off).
GST_PLUGINS_OPTIONAL=(ximagesrc webrtcdsp va nvcodec)

export DEBIAN_FRONTEND=noninteractive
# The tools below are AppImages too; there is no FUSE in a build container.
export APPIMAGE_EXTRACT_AND_RUN=1

echo "==> Ubuntu packages"
apt-get update -q
apt-get install -y -q --no-install-recommends \
  build-essential ca-certificates curl file patchelf pkg-config clang libclang-dev \
  desktop-file-utils libglib2.0-bin \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev \
  libgtk-4-dev libadwaita-1-dev libpipewire-0.3-dev librsvg2-common \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-nice gstreamer1.0-pipewire

echo "==> Rust"
if [ ! -x "$HOME/.cargo/bin/cargo" ]; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
    sh -s -- -y --profile minimal --default-toolchain stable
fi
export PATH="$HOME/.cargo/bin:$PATH"

echo "==> Build"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$SRC/Cargo.toml" | head -n1)
export CARGO_TARGET_DIR="$WORK/target"
cargo build --release --locked --manifest-path "$SRC/Cargo.toml" \
  -p harmony-media -p harmony-signaling -p harmony-desktop

echo "==> Tools"
tools="$WORK/tools"
mkdir -p "$tools"
fetch() { # url file sha256
  # A cached copy from another version (or tampered with) is fetched again.
  if [ -f "$tools/$2" ] && ! echo "$3  $tools/$2" | sha256sum -c --quiet --status; then
    rm -f "$tools/$2"
  fi
  if [ ! -f "$tools/$2" ]; then
    curl -sSfLo "$tools/$2.part" "$1"
    if ! echo "$3  $tools/$2.part" | sha256sum -c --quiet --status; then
      echo "error: $2 does not match its SHA-256 ($1)" >&2
      rm -f "$tools/$2.part"
      exit 1
    fi
    mv "$tools/$2.part" "$tools/$2"
  fi
  chmod +x "$tools/$2"
}
fetch "https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_VERSION/linuxdeploy-x86_64.AppImage" \
  linuxdeploy-x86_64.AppImage "$LINUXDEPLOY_SHA256"
fetch "https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gstreamer/$GST_PLUGIN_COMMIT/linuxdeploy-plugin-gstreamer.sh" \
  linuxdeploy-plugin-gstreamer.sh "$GST_PLUGIN_SHA256"
fetch "https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/$GTK_PLUGIN_COMMIT/linuxdeploy-plugin-gtk.sh" \
  linuxdeploy-plugin-gtk.sh "$GTK_PLUGIN_SHA256"
fetch "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-x86_64.AppImage" \
  appimagetool-x86_64.AppImage "$APPIMAGETOOL_SHA256"
# The static AppImage runtime (no libfuse2): appimagetool would download
# the newest one, unchecked, on every run.
fetch "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-x86_64" \
  runtime-x86_64 "$RUNTIME_SHA256"
fetch "https://github.com/cloudflare/cloudflared/releases/download/$CLOUDFLARED_VERSION/cloudflared-linux-amd64" \
  cloudflared "$CLOUDFLARED_SHA256"
export PATH="$tools:$PATH"

echo "==> AppDir"
appdir="$WORK/AppDir"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin"
for bin in harmony harmony-send harmony-recv harmony-signaling; do
  install -m755 "$CARGO_TARGET_DIR/release/$bin" "$appdir/usr/bin/"
done
install -m755 "$tools/cloudflared" "$appdir/usr/bin/"

plugins="$WORK/gst-plugins"
rm -rf "$plugins"
mkdir -p "$plugins"
gst_dir=/usr/lib/x86_64-linux-gnu/gstreamer-1.0
for plugin in "${GST_PLUGINS[@]}"; do
  cp "$gst_dir/libgst$plugin.so" "$plugins/"
done
for plugin in "${GST_PLUGINS_OPTIONAL[@]}"; do
  cp "$gst_dir/libgst$plugin.so" "$plugins/" ||
    echo "warning: optional GStreamer plugin $plugin not found" >&2
done

export GSTREAMER_PLUGINS_DIR="$plugins"
export GSTREAMER_HELPERS_DIR=/usr/lib/x86_64-linux-gnu/gstreamer1.0/gstreamer-1.0
export DEPLOY_GTK_VERSION=4
data="$SRC/apps/desktop/data"
# The packages' entry runs /usr/bin/harmony; linuxdeploy wants the bare
# name, found in the AppDir (the app rewrites Exec to the AppImage's path
# when it adds itself to the menu, see apps/desktop/src/appimage.rs).
desktop="$WORK/io.github.harmony.Harmony.desktop"
sed 's|^Exec=/usr/bin/harmony |Exec=harmony |' "$data/io.github.harmony.Harmony.desktop" > "$desktop"
grep -q '^Exec=harmony ' "$desktop" || { echo "unexpected Exec in the .desktop file" >&2; exit 1; }
linuxdeploy-x86_64.AppImage --appdir "$appdir" \
  --desktop-file "$desktop" \
  --icon-file "$data/io.github.harmony.Harmony.svg" \
  --executable "$appdir/usr/bin/harmony" \
  --executable "$appdir/usr/bin/harmony-send" \
  --executable "$appdir/usr/bin/harmony-recv" \
  --executable "$appdir/usr/bin/harmony-signaling" \
  --plugin gtk --plugin gstreamer \
  --exclude-library 'libpipewire-0.3.so*' \
  --exclude-library 'libdrm.so*' --exclude-library 'libdrm_*.so*' \
  --exclude-library 'libgbm.so*' --exclude-library 'libvulkan.so*' \
  --exclude-library 'libva.so*' --exclude-library 'libva-*.so*'

# NSS: Ubuntu's libsrtp2 encrypts with it, and linuxdeploy leaves it out
# (excludelist). On other distributions the host's NSS then fails to set up
# SRTP ("Could not initialize SRTP encoder"), so bundle Ubuntu's. softokn and
# freebl are loaded at run time from the directory of libnss3.
for lib in libnss3 libnssutil3 libsmime3 libsoftokn3 libfreebl3 libfreeblpriv3 \
  libnspr4 libplc4 libplds4; do
  cp -L "/usr/lib/x86_64-linux-gnu/$lib.so" "$appdir/usr/lib/"
done

# Runs after the plugins' hooks (alphabetical order).
cat > "$appdir/apprun-hooks/zz-harmony.sh" <<'HOOK'
# Harmony: cloudflared and harmony-signaling are bundled.
export PATH="$APPDIR/usr/bin:$PATH"
# The GTK plugin pins a theme; libadwaita follows the system's light/dark
# style by itself. It also forces X11 (GDK_BACKEND=x11): kept, since the
# AppImage has only been tested that way (through XWayland on Wayland).
unset GTK_THEME
# Our own plugin registry, never mixed with the system GStreamer's.
export GST_REGISTRY_1_0="${XDG_CACHE_HOME:-$HOME/.cache}/harmony/gstreamer-registry.bin"
# Hardware video (VA-API) drivers come from the system.
export LIBVA_DRIVERS_PATH="${LIBVA_DRIVERS_PATH:-/usr/lib/x86_64-linux-gnu/dri:/usr/lib64/dri:/usr/lib/dri}"
HOOK
# linuxdeploy wrote AppRun listing only the hooks that existed then (its
# plugins'): source ours too, last, or none of the above applies.
sed -i 's|^exec "$this_dir"/AppRun.wrapped|source "$this_dir"/apprun-hooks/"zz-harmony.sh"\n&|' "$appdir/AppRun"
grep -q 'zz-harmony.sh' "$appdir/AppRun" || { echo "AppRun does not load zz-harmony.sh" >&2; exit 1; }

echo "==> AppImage"
mkdir -p "$OUT"
appimage="$OUT/Harmony-$version-x86_64.AppImage"
ARCH=x86_64 appimagetool-x86_64.AppImage --no-appstream --runtime-file "$tools/runtime-x86_64" \
  "$appdir" "$appimage"
ls -la "$appimage"
