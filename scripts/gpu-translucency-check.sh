#!/usr/bin/env bash
# Checks on a real GPU that the cards' fill is as translucent as its opacity
# says: the colour inside a card must be the fill blended over the
# background, on two different backgrounds. A surface format with a 2-bit
# alpha channel (Rgb10a2Unorm, which iced_wgpu 0.14.0 picks on Mesa)
# rounds the opacity and fails this; the software renderer of
# headless-e2e.sh never offers such formats, so only a GPU shows it.
#
# Runs the popup in a headless sway that renders with the GPU
# (WLR_RENDERER=gles2 on DRM_DEVICE, default /dev/dri/renderD128, opened
# for rendering only), once per wgpu backend in BACKENDS (default "vulkan
# gl"). Exits non-zero if any check fails.
#
# Run from the repo root. It re-runs itself inside `nix develop`.
set -euo pipefail

if [[ "${CABLEGRAM_E2E_IN_NIX:-}" != 1 ]]; then
  export CABLEGRAM_E2E_IN_NIX=1
  exec nix develop --command "$0" "$@"
fi

if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --package cablegram
  BIN=$(cargo metadata --format-version 1 --no-deps |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/debug/cablegram
fi
DRM_DEVICE=${DRM_DEVICE:-/dev/dri/renderD128}
BACKENDS=${BACKENDS:-vulkan gl}
WORK=$(realpath -m "${WORK:-$(mktemp -d)}")
SYSFS=$WORK/sysfs
REPORTS=$WORK/reports
rm -rf "$SYSFS" "$REPORTS"
mkdir -p "$REPORTS"
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_RUNTIME_DIR
# No config file: only the command line counts.
export XDG_CONFIG_HOME=$WORK/config

cleanup() {
  [[ -n "${POPUP_PID:-}" ]] && kill "$POPUP_PID" 2>/dev/null || true
  [[ -n "${SWAY_PID:-}" ]] && kill "$SWAY_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
attr() { mkdir -p "$1"; printf '%s\n' "$3" > "$1/$2"; }

# One Type-C port and a USB root hub with one port the user can plug into
# (`usb2-port1`); the stick is plugged into it and unplugged, as
# scripts/headless-e2e.sh builds devices.
mkdir -p "$SYSFS/class/typec/port0"
for f in idVendor:1d6b idProduct:0003 bDeviceClass:09 speed:10000; do
  attr "$SYSFS/bus/usb/devices/usb2" "${f%%:*}" "${f#*:}"
done
PORT=$SYSFS/bus/usb/devices/usb2/2-0:1.0/usb2-port1
attr "$PORT" connect_type hotplug
report() { printf '%s\n' "$2" > "$REPORTS/$1.tmp" && mv "$REPORTS/$1.tmp" "$REPORTS/$1.json"; }
plug_stick() {
  attr "$SYSFS/class/typec/port0-partner" type ""
  local d=$SYSFS/bus/usb/devices/2-1
  attr "$d" idVendor 1234; attr "$d" idProduct 5678; attr "$d" bDeviceClass 00
  attr "$d" product "Backup Stick"; attr "$d" speed 480
  attr "$d" removable unknown; attr "$d" authorized 1
  attr "$d/2-1:1.0" bInterfaceClass 08
  # Last, as the kernel does once the drivers have probed: the device and
  # its port link to each other.
  ln -sfn "$PORT" "$d/port"
  ln -sfn "$d" "$PORT/device"
  report port0 '{"state":"no_power_delivery","role":"source","mode":"default"}'
}
unplug_stick() {
  rm -r "$SYSFS/class/typec/port0-partner" "$SYSFS/bus/usb/devices/2-1"
  report port0 '{"state":"disconnected"}'
}

# The two backgrounds, far apart, and the card's fill and opacity
# (crates/cablegram/src/view/mod.rs FILL; --opacity below).
BG_A=2d3a4a
BG_B=d0e0c0
FILL=1c1c1e
OPACITY=0.5

cat > "$WORK/sway.conf" <<EOF
output HEADLESS-1 resolution 1600x1000 bg #$BG_A solid_color
default_border none
EOF
WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=gles2 WLR_RENDER_DRM_DEVICE=$DRM_DEVICE \
  WLR_LIBINPUT_NO_DEVICES=1 sway -c "$WORK/sway.conf" >"$WORK/sway.log" 2>&1 &
SWAY_PID=$!
for _ in $(seq 50); do
  WAYLAND_DISPLAY=$(cd "$XDG_RUNTIME_DIR" && ls wayland-* 2>/dev/null | grep -v lock | head -1) || true
  [[ -n "${WAYLAND_DISPLAY:-}" ]] && break
  sleep 0.1
done
[[ -n "${WAYLAND_DISPLAY:-}" ]] || fail "sway did not start (see $WORK/sway.log)"
export WAYLAND_DISPLAY
SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -1)
export SWAYSOCK
background() { swaymsg "output HEADLESS-1 bg #$1 solid_color" >/dev/null; }
# Sets background $1 and screenshots to $2 once the screen shows it (its
# top-right pixel, far from any card, has the new colour).
shot_on() { # background path
  background "$1"
  for _ in $(seq 100); do
    grim "$2"
    python3 -c '
import sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
sys.exit(image.getpixel((image.width - 1, 0)) != tuple(bytes.fromhex(sys.argv[2])))' "$2" "$1" && return 0
  done
  fail "the background never turned #$1"
}

wait_for_log() {
  for _ in $(seq 500); do
    grep -qF -- "$1" "$WORK/popup.log" && return 0
    sleep 0.01
  done
  fail "popup never logged: $1 (log: $(cat "$WORK/popup.log"))"
}

# Prints the colour inside the card on shot $2 (its fill below the text,
# found by comparing with idle shot $1) and, after it, the colour expected
# there for background $3: "r g b r g b".
inside() { # idle shot background
  python3 - "$@" "$FILL" "$OPACITY" <<'EOF'
import sys
from PIL import Image, ImageChops
idle, shot = (Image.open(p).convert("RGB") for p in sys.argv[1:3])
bg, fill = (bytes.fromhex(c) for c in sys.argv[3:5])
opacity = float(sys.argv[5])
w, h = shot.size
box = (0, h - 400, w // 3, h)
diff = ImageChops.difference(idle.crop(box), shot.crop(box)).convert("L").point(lambda v: 255 if v > 8 else 0)
left, top, right, bottom = diff.getbbox()
# Inside the 1 px border, past the 14 px corner and below the text: the
# card's 10 px bottom padding.
x, y = box[0] + left + 20, box[1] + bottom - 4
got = shot.getpixel((x, y))
want = tuple(round(opacity * f + (1 - opacity) * b) for f, b in zip(fill, bg))
print(*got, *want)
EOF
}

for backend in $BACKENDS; do
  : >"$WORK/popup.log"
  WGPU_BACKEND=$backend RUST_LOG=iced_wgpu=info "$BIN" --sysfs-root "$SYSFS" --report-dir "$REPORTS" \
    --side port0=left --opacity "$OPACITY" >>"$WORK/popup.log" 2>&1 &
  POPUP_PID=$!
  wait_for_log "cablegram: ready"
  grep -q "GPU adapter: llvmpipe" "$WORK/popup.log" && fail "$backend: wgpu picked the software renderer"
  shot_on "$BG_A" "$WORK/idle-a.png"
  shot_on "$BG_B" "$WORK/idle-b.png"
  background "$BG_A"
  plug_stick
  wait_for_log "port0: 480 Mb/s"
  # The slide-in (300 ms, model/stack.rs SLIDE_IN) and three frames at 60 Hz.
  sleep 0.35
  shot_on "$BG_A" "$WORK/$backend-a.png"
  shot_on "$BG_B" "$WORK/$backend-b.png"
  kill "$POPUP_PID"; wait "$POPUP_PID" 2>/dev/null || true; POPUP_PID=
  unplug_stick
  format=$(grep -o 'Selected format: [^ ]*' "$WORK/popup.log" | head -1) || format="format not logged"
  adapter=$(grep -o 'GPU adapter: .*' "$WORK/popup.log")
  for bg in a b; do
    case $bg in a) hex=$BG_A ;; b) hex=$BG_B ;; esac
    read -r r g b wr wg wb < <(inside "$WORK/idle-$bg.png" "$WORK/$backend-$bg.png" "$hex")
    # 8-bit rounding of the fill, of the blend, and of the compositor's
    # output, and of the expected value here: half a level each, so 2
    # levels at most.
    for pair in "$r $wr" "$g $wg" "$b $wb"; do
      read -r got want <<<"$pair"
      (( got - want <= 2 && want - got <= 2 )) ||
        fail "$backend ($adapter, $format): inside the card over #$hex is ($r, $g, $b), expected ($wr, $wg, $wb)"
    done
    echo "ok: $backend ($adapter, $format): over #$hex the card is ($r, $g, $b), expected ($wr, $wg, $wb)"
  done
done
echo PASS
