#!/usr/bin/env bash
# Stand-in for a viewer on Ubuntu 24.04 / Zorin OS 18: installs the .deb from
# dist/ in a clean ubuntu:24.04 container.
#
#   packaging/deb/test-in-ubuntu.sh           # install check only
#   packaging/deb/test-in-ubuntu.sh <link>    # also watch a room
#
# With a link, video and audio play on this desktop: the container borrows
# the host's Wayland and PipeWire sockets and its network (no NAT between
# the two sides, so it does not test connecting over the internet).
# Needs Docker; falls back to sudo when not in the docker group. Run it
# without sudo, from the repository root, so the session sockets are found.
set -euo pipefail

link=${1:-}
deb=$(ls dist/harmony_*_amd64.deb 2>/dev/null | sort -V | tail -n 1 || true)
[[ -n $deb ]] || { echo "no dist/harmony_*_amd64.deb: build it first" >&2; exit 1; }
runtime=${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR is not set}

check='
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq "/dist/$DEB" gstreamer1.0-tools >/dev/null
echo "installed: $(dpkg-query -W -f="\${Package} \${Version}" harmony)"
echo "gstreamer: $(dpkg-query -W -f="\${Version}" libgstreamer1.0-0)"
missing=0
for e in webrtcbin nicesrc dtlssrtpdec srtpdec rtph264depay h264parse avdec_h264 \
         rtpopusdepay opusdec audioconvert audioresample videoconvert \
         autovideosink pipewiresink pipewiresrc ximagesrc x264enc opusenc \
         webrtcdsp webrtcechoprobe level audiomixer volume; do
  if gst-inspect-1.0 --exists "$e" 2>/dev/null; then echo "  ok      $e"
  else echo "  MISSING $e"; missing=1; fi
done
harmony-send --help >/dev/null
harmony-recv --help >/dev/null
command -v harmony >/dev/null && echo "  ok      harmony (desktop app)"
[ $missing = 0 ] && echo "all required elements present" || exit 1
if [ -n "$LINK" ]; then
  echo "watching $LINK (close the video window or Ctrl+C to stop)"
  exec harmony-recv "$LINK"
fi
'

args=(--rm -i --network host
  -v "$PWD/dist:/dist:ro"
  -e DEB="$(basename "$deb")" -e LINK="$link" -e RUST_LOG="${RUST_LOG:-info}")
if [[ -n $link ]]; then
  args+=(-t
    -e XDG_RUNTIME_DIR=/run/host
    -e WAYLAND_DISPLAY=wayland-0
    -v "$runtime/${WAYLAND_DISPLAY:?needs a Wayland session}:/run/host/wayland-0"
    -v "$runtime/pipewire-0:/run/host/pipewire-0")
fi

docker=(docker)
docker info >/dev/null 2>&1 || docker=(sudo docker)
"${docker[@]}" run "${args[@]}" ubuntu:24.04 bash -c "$check"
