#!/usr/bin/env bash
# Builds the AppImage without root or Docker: unpacks Ubuntu 24.04
# (ubuntu-base, checksum verified) into a cache directory and runs build.sh
# there, inside a user namespace. Needs util-linux `unshare` with
# --map-auto (newuidmap and an entry for you in /etc/subuid and /etc/subgid).
#
#   packaging/appimage/build-rootless.sh     → dist/Harmony-<version>-x86_64.AppImage
#
# Cache (≈ 6 GB: Ubuntu, Rust, build): $HARMONY_APPIMAGE_CACHE, default
# ~/.cache/harmony-appimage. Delete it to start over.
set -euo pipefail

repo="$(cd "$(dirname "$0")/../.." && pwd)"
cache="${HARMONY_APPIMAGE_CACHE:-$HOME/.cache/harmony-appimage}"
base=ubuntu-base-24.04.5-base-amd64.tar.gz
base_url=https://cdimage.ubuntu.com/ubuntu-base/releases/24.04/release
root="$cache/root"
out="$repo/dist"

mkdir -p "$cache/dl" "$out"
if [ ! -x "$root/usr/bin/apt-get" ]; then
  echo "==> Ubuntu 24.04 base"
  (
    cd "$cache/dl"
    [ -f "$base" ] || curl -sSfLO "$base_url/$base"
    curl -sSfL "$base_url/SHA256SUMS" | grep " \*\?$base\$" | sha256sum -c -
  )
  mkdir -p "$root"
  unshare --map-auto --map-root-user tar -xzf "$cache/dl/$base" -C "$root"
fi
mkdir -p "$root/src" "$root/out" "$root/build"

# Inside the namespace we are root; files created there belong to you.
unshare --map-auto --map-root-user --mount --pid --fork --kill-child -- \
  bash -euo pipefail -c '
    root="$1"; repo="$2"; out="$3"
    mount --rbind /dev "$root/dev"
    mount -t proc proc "$root/proc"
    mount --bind "$repo" "$root/src"
    mount --bind "$out" "$root/out"
    cp -L /etc/resolv.conf "$root/etc/resolv.conf"
    exec chroot "$root" /usr/bin/env -i HOME=/root TERM="${TERM:-dumb}" \
      PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
      bash /src/packaging/appimage/build.sh
  ' _ "$root" "$repo" "$out"
