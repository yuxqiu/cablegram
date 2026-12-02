#!/usr/bin/env bash
# End-to-end check of the cablegram binary in a headless sway session, and
# in niri nested inside it for blur.
#
# Drives the real binary against a fixture sysfs tree and report directory,
# "plugs" devices by editing them, and checks screenshots: a card must be
# drawn on the expected screen edge after a plug and be gone after the
# hide delay. Exits non-zero on the first failed check. Screenshots are left
# in $OUT for inspection.
#
# Run from the repo root. It re-runs itself inside `nix develop`, whose
# shell has sway, niri, grim, bc and Python with Pillow.
set -euo pipefail

if [[ "${CABLEGRAM_E2E_IN_NIX:-}" != 1 ]]; then
  export CABLEGRAM_E2E_IN_NIX=1
  exec nix develop --command "$0" "$@"
fi

# Without BIN, test the current source: build it first, so a stale binary
# never passes for it.
if [[ -z "${BIN:-}" ]]; then
  cargo build --quiet --package cablegram
  # Wherever cargo put it: CARGO_TARGET_DIR or a cargo config can move it.
  BIN=$(cargo metadata --format-version 1 --no-deps |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')/debug/cablegram
fi
# Absolute, since XDG_CONFIG_HOME below must be: a relative one is ignored
# (XDG Base Directory Specification), and the popup would read ~/.config.
WORK=$(realpath -m "${WORK:-$(mktemp -d)}")
OUT=${OUT:-$WORK/shots}
SYSFS=$WORK/sysfs
REPORTS=$WORK/reports
# The popup reads its default config file from here, never the user's own.
XDG_CONFIG_HOME=$WORK/config
export XDG_CONFIG_HOME
CONFIG=$XDG_CONFIG_HOME/cablegram/config.toml
# A rerun with the same WORK starts from a clean fixture.
rm -rf "$SYSFS" "$REPORTS" "$OUT" "$XDG_CONFIG_HOME"
mkdir -p "$OUT" "$REPORTS" "$(dirname "$CONFIG")"
# Cards are drawn in Fira Sans from the dev shell, not in whatever font the
# machine has, so the screenshots look the same everywhere. The steps that
# test font handling set their own FONTCONFIG_FILE.
FONTCONFIG_FILE=$WORK/fonts.conf
export FONTCONFIG_FILE
cat >"$FONTCONFIG_FILE" <<EOF
<?xml version="1.0"?>
<fontconfig>
  <dir>$CABLEGRAM_E2E_CARD_FONTS</dir>
  <alias binding="strong"><family>sans-serif</family><prefer><family>Fira Sans</family></prefer></alias>
</fontconfig>
EOF
# The Wayland socket lives here, and Unix socket paths are limited to 108
# bytes (sun_path), so this stays a short temp dir even when WORK is long.
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_RUNTIME_DIR

cleanup() {
  [[ -n "${POPUP_PID:-}" ]] && kill "$POPUP_PID" 2>/dev/null || true
  [[ -n "${NIRI_PID:-}" ]] && kill "$NIRI_PID" 2>/dev/null || true
  [[ -n "${SWAY_PID:-}" ]] && kill "$SWAY_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; echo "screenshots: $OUT" >&2; exit 1; }

attr() { mkdir -p "$1"; printf '%s\n' "$3" > "$1/$2"; }

# --- fixture: two Type-C ports, one USB root hub, a USB4 host router -------
mkdir -p "$SYSFS/class/typec/port0" "$SYSFS/class/typec/port1"
attr "$SYSFS/class/typec/port1/physical_location" horizontal_position left
attr "$SYSFS/class/typec/port0/physical_location" horizontal_position center
for f in idVendor:1d6b idProduct:0003 bDeviceClass:09 speed:10000; do
  attr "$SYSFS/bus/usb/devices/usb2" "${f%%:*}" "${f#*:}"
done
mkdir -p "$SYSFS/bus/thunderbolt/devices/0-0"

usb_device() { # bus_port product device_class interface_class speed
  local d=$SYSFS/bus/usb/devices/$1
  attr "$d" idVendor 1234; attr "$d" idProduct 5678
  attr "$d" bDeviceClass "$3"; attr "$d" product "$2"; attr "$d" speed "$5"
  attr "$d" removable unknown; attr "$d" authorized 1
  attr "$d/$1:1.0" bInterfaceClass "$4"
  # A USB 3 device has a BOS (USB 3.2 §9.6.2): a USB 2.0 extension and a
  # SuperSpeed capability listing Full, High and Gen 1 speeds, as in
  # crates/cablegram/tests/common/mod.rs.
  if (( $5 >= 5000 )); then
    printf '\x05\x0f\x16\x00\x02\x07\x10\x02\x02\x00\x00\x00\x0a\x10\x03\x00\x0e\x00\x01\x0a\xff\x07' \
      > "$d/bos_descriptors"
  fi
  # Last, as the kernel does once its drivers have probed, a device and the
  # hub port it hangs from link to each other. On a root hub that port is
  # one the user can plug into unless a step wired it already; behind a hub
  # it is <hub>:1.0/<hub>-portN.
  local port
  if [[ $1 != *.* ]]; then
    local bus=${1%%-*} n=${1#*-}
    port=$SYSFS/bus/usb/devices/usb$bus/$bus-0:1.0/usb$bus-port$n
    [[ -e $port/connect_type ]] || attr "$port" connect_type hotplug
  else
    local hub=${1%.*}
    port=$SYSFS/bus/usb/devices/$hub/$hub:1.0/$hub-port${1##*.}
    mkdir -p "$port"
  fi
  ln -sfn "$port" "$d/port"
  ln -sfn "$d" "$port/device"
}
report() { printf '%s\n' "$2" > "$REPORTS/$1.tmp" && mv "$REPORTS/$1.tmp" "$REPORTS/$1.json"; }

# --- compositor ------------------------------------------------------------
cat > "$WORK/sway.conf" <<'EOF'
output HEADLESS-1 resolution 1600x1000 bg #2d3a4a solid_color
default_border none
EOF
WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  sway -c "$WORK/sway.conf" >"$WORK/sway.log" 2>&1 &
SWAY_PID=$!
for _ in $(seq 50); do
  WAYLAND_DISPLAY=$(cd "$XDG_RUNTIME_DIR" && ls wayland-* 2>/dev/null | grep -v lock | head -1) || true
  [[ -n "${WAYLAND_DISPLAY:-}" ]] && break
  sleep 0.1
done
[[ -n "${WAYLAND_DISPLAY:-}" ]] || fail "sway did not start (see $WORK/sway.log)"
export WAYLAND_DISPLAY

# Compares screenshots with an idle one near one screen edge (the bottom
# 400 px of the left or right third) and prints, for each, five numbers:
# how many pixels changed, the highest and lowest changed rows, and the
# leftmost and rightmost changed columns (-1 for each if none). A card's
# dark fill differs from the background by about 27
# luminance levels, so a difference above 8 counts as changed. A shot may be
# the whole output or just that region (grim -g); without shots, prints the
# region as grim's geometry.
measure_all() { # idle-path side [shot-path...]
  python3 - "$@" <<'EOF'
import sys
from PIL import Image, ImageChops
idle, side = Image.open(sys.argv[1]).convert("RGB"), sys.argv[2]
w, h = idle.size
box = (0, h - 400, w // 3, h) if side == "left" else (w - w // 3, h - 400, w, h)
region = (box[2] - box[0], box[3] - box[1])
if len(sys.argv) == 3:
    print(f"{box[0]},{box[1]} {region[0]}x{region[1]}")
for path in sys.argv[3:]:
    now = Image.open(path).convert("RGB")
    if now.size != region:
        now = now.crop(box)
    diff = ImageChops.difference(idle.crop(box), now).convert("L").point(lambda v: 255 if v > 8 else 0)
    bbox = diff.getbbox()
    print(diff.histogram()[255], *((bbox[1], bbox[3], bbox[0], bbox[2]) if bbox else (-1, -1, -1, -1)))
EOF
}
measure() { measure_all "$OUT/${3:-idle}.png" "$2" "$OUT/$1.png"; } # shot side [idle shot, default idle]
changed() { measure "$@" | cut -d' ' -f1; }
top() { measure "$@" | cut -d' ' -f2; }
bottom() { measure "$@" | cut -d' ' -f3; }
height() { measure "$@" | awk '{ print $3 - $2 }'; }
width() { measure "$@" | awk '{ print $5 - $4 }'; }
expect_card() { # shot side [idle shot]
  local n; n=$(changed "$@")
  (( n > 5000 )) || fail "$1: expected a card on the $2 edge, $n pixels changed"
  echo "ok: $1 shows a card on the $2 edge ($n px)"
}
expect_none() { # shot side [idle shot]
  local n; n=$(changed "$@")
  (( n == 0 )) || fail "$1: expected nothing on the $2 edge, $n pixels changed"
  echo "ok: $1 has nothing on the $2 edge"
}

# --- run -------------------------------------------------------------------
# Timing, from the popup's constants:
# - A card is logged as its slide-in starts (or, already on screen, when it
#   changes), then slides in over 300 ms (crates/cablegram/src/model/stack.rs
#   SLIDE_IN). SETTLE_FRAME adds 50 ms, three frames of the headless
#   output's 60 Hz, for the last frame to reach the screenshot.
# - A plug shows no card until the port's reading has been the same for
#   2 s (crates/cablegram/src/model/tracker.rs QUIET); the fixtures' reports
#   don't make it wait for USB-PD.
# - It hides 4 s after it was shown (crates/cablegram/src/model/tracker.rs
#   VISIBLE_FOR), then slides out over 300 ms (model/stack.rs SLIDE_OUT);
#   its slot then closes over 150 ms (model/stack.rs CLOSE_UP). A
#   receptacle's own card follows new data for 8 s after the plug
#   (model/inventory.rs UPDATE_WINDOW). The
#   gap above a card is 8 px (view/mod.rs CARD_GAP).
# - A device first read up to 1 s before a plug counts as that plug's
#   (model/inventory.rs PLUG_LOOKBACK), so plugs meant as separate are that far
#   apart.
# - Waits for the popup's log poll every 10 ms (well under the 300 ms
#   slide, so the halfway-in check samples early enough), up to WAIT_LIMIT: a bound
#   for the 2 s quiet time plus a refresh (100 ms `READ_AFTER` plus a sysfs
#   read), not a timing claim.
SLIDE_IN=0.3
QUIET=2
SETTLE_FRAME=0.05
VISIBLE_FOR=4
UPDATE_WINDOW=8
PLUG_LOOKBACK=1
SLIDE_OUT=0.3
CARD_GAP=8
WAIT_LIMIT=5

now() { date +%s.%N; }
sleep_until() { local d; d=$(echo "$1 - $(now)" | bc -l); (( $(echo "$d > 0" | bc -l) )) && sleep "$d"; return 0; }
# Waits until the popup has logged a line containing $1; prints when.
wait_for_log() {
  local deadline; deadline=$(echo "$(now) + $WAIT_LIMIT" | bc -l)
  until grep -qF -- "$1" "$WORK/popup.log"; do
    (( $(echo "$(now) > $deadline" | bc -l) )) || { sleep 0.01; continue; }
    fail "popup never logged: $1 (log: $(cat "$WORK/popup.log"))"
  done
  now
}
# Waits for a card's log line, then for its slide-in, and screenshots it.
# With a mid name, also screenshots halfway through the slide.
shot_card() { # name logged-text [mid-name]
  local shown_at; shown_at=$(wait_for_log "$2")
  if [[ -n "${3:-}" ]]; then
    sleep_until "$(echo "$shown_at + $SLIDE_IN / 6" | bc -l)"
    grim "$OUT/$3.png"
  fi
  sleep_until "$(echo "$shown_at + $SLIDE_IN + $SETTLE_FRAME" | bc -l)"
  grim "$OUT/$1.png"
  echo "ok: card said \"$2\""
  LAST_SHOWN_AT=$shown_at
}

start_popup() { # extra args...; REPORT_DIR overrides $REPORTS
  : >"$WORK/popup.log"
  # The headless session has no GPU: wgpu draws with OpenGL on Mesa's
  # software driver (llvmpipe).
  WGPU_BACKEND=gl LIBGL_ALWAYS_SOFTWARE=1 "$BIN" --sysfs-root "$SYSFS" --report-dir "${REPORT_DIR:-$REPORTS}" "$@" \
    >>"$WORK/popup.log" 2>&1 &
  POPUP_PID=$!
}
stop_popup() { kill "$POPUP_PID"; wait "$POPUP_PID" 2>/dev/null || true; }
alive() { kill -0 "$POPUP_PID" 2>/dev/null || fail "cablegram exited: $(cat "$WORK/popup.log")"; }
# Waits for the popup to exit by itself and sets EXIT_STATUS; $1 names the
# case for the failure message.
wait_exit() {
  for _ in $(seq $((WAIT_LIMIT * 20))); do kill -0 "$POPUP_PID" 2>/dev/null || break; sleep 0.05; done
  if kill -0 "$POPUP_PID" 2>/dev/null; then fail "$1: popup still running"; fi
  EXIT_STATUS=0
  wait "$POPUP_PID" || EXIT_STATUS=$?
  POPUP_PID=
}

plug_display() { # on port1
  attr "$SYSFS/class/typec/port1-partner" type ""
  attr "$SYSFS/bus/thunderbolt/devices/0-1" device_name "Display 27"
  attr "$SYSFS/bus/thunderbolt/devices/0-1" vendor_name Acme
  attr "$SYSFS/bus/thunderbolt/devices/0-1" rx_speed "20.0 Gb/s"
  attr "$SYSFS/bus/thunderbolt/devices/0-1" rx_lanes 2
  attr "$SYSFS/bus/thunderbolt/devices/0-0/usb4_port1" link usb4
  usb_device 2-3 "Display Hub" 09 09 10000
  report port1 '{"state":"contract","role":"sink",
    "contract":{"rdo":537332162,"source_pdos":[{"type":"fixed","voltage_mv":5000,"max_current_ma":3000},{"type":"fixed","voltage_mv":20000,"max_current_ma":4500}]}}'
}
unplug_display() {
  rm -r "$SYSFS/class/typec/port1-partner" "$SYSFS/bus/thunderbolt/devices/0-1" "$SYSFS/bus/usb/devices/2-3"
  report port1 '{"state":"disconnected"}'
}
plug_stick() { # on port0, powered by the laptop
  attr "$SYSFS/class/typec/port0-partner" type ""
  usb_device 2-1 "Backup Stick" 00 08 480
  report port0 '{"state":"no_power_delivery","role":"source","mode":"default"}'
}
unplug_stick() {
  rm -r "$SYSFS/class/typec/port0-partner" "$SYSFS/bus/usb/devices/2-1"
  report port0 '{"state":"disconnected"}'
}
disk() { # bus_port sectors: a block device under the device's first interface
  attr "$SYSFS/bus/usb/devices/$1/$1:1.0/host0/target0:0:0" uevent DEVTYPE=scsi_target
  mkdir -p "$SYSFS/bus/usb/devices/$1/$1:1.0/host0/target0:0:0/power"
  attr "$SYSFS/bus/usb/devices/$1/$1:1.0/host0/target0:0:0/0:0:0:0/block/sda" size "$2"
}
plug_hub() { # on port0: two drives, an empty card reader and a keyboard behind it
  attr "$SYSFS/class/typec/port0-partner" type ""
  usb_device 2-2 "Travel Hub" 09 09 5000
  usb_device 2-2.1 "Backup Stick" 00 08 480
  disk 2-2.1 31277232
  usb_device 2-2.2 "Pocket SSD" 00 08 5000
  disk 2-2.2 1953525168
  usb_device 2-2.3 "SD Reader" 00 08 480
  disk 2-2.3 0
  usb_device 2-2.4 "Keyboard" 00 03 12
  report port0 '{"state":"no_power_delivery","role":"source","mode":"default"}'
}
unplug_hub() {
  rm -r "$SYSFS/class/typec/port0-partner" "$SYSFS"/bus/usb/devices/2-2 "$SYSFS"/bus/usb/devices/2-2.*
  report port0 '{"state":"disconnected"}'
}

# 0. port1 takes the firmware's "left"; port0's firmware says "center", and
#    nothing sets a side for it: it takes the default, so the popup starts.
start_popup
wait_for_log "cablegram: ready" >/dev/null
alive
stop_popup
echo "ok: starts when port0 has no usable side"

#    A config file it can't use stops it with status 2 as well, naming the
#    file and the line at fault: a bad value in the default file, and a
#    --config file that doesn't exist.
printf '[sides]\nport0 = "top"\n' >"$CONFIG"
start_popup
wait_exit "bad config value"
(( EXIT_STATUS == 2 )) || fail "bad config value: expected exit status 2, got $EXIT_STATUS"
grep -qF "$CONFIG: TOML parse error" "$WORK/popup.log" && grep -qF 'port0 = "top"' "$WORK/popup.log" ||
  fail "bad config value: error doesn't name the file and line: $(cat "$WORK/popup.log")"
echo "ok: refuses to start with a bad value in the config file, naming it"
start_popup --config "$WORK/missing.toml"
wait_exit "missing --config"
(( EXIT_STATUS == 2 )) || fail "missing --config: expected exit status 2, got $EXIT_STATUS"
grep -qF "cannot read $WORK/missing.toml" "$WORK/popup.log" ||
  fail "missing --config: error doesn't name the file: $(cat "$WORK/popup.log")"
echo "ok: refuses to start when the --config file is missing"

# From here on, the config file puts port0 on the right. Checks 1 to 4 run
# with it alone; later ones pass --side port0=left, which must win over it.
printf '[sides]\nport0 = "right"\n' >"$CONFIG"

#    A report directory that can't be watched (here: its parent is
#    missing) needs the setting fixed, so it stops with status 2 as well.
REPORT_DIR=$WORK/no-such-parent/reports start_popup
wait_exit "unwatchable report directory"
(( EXIT_STATUS == 2 )) || fail "unwatchable report directory: expected exit status 2, got $EXIT_STATUS"
grep -qF "cannot watch $WORK/no-such-parent/reports" "$WORK/popup.log" ||
  fail "unwatchable report directory: error doesn't name it: $(cat "$WORK/popup.log")"
echo "ok: refuses to run with a report directory it can't watch"

#    libwayland-client is loaded at run time, so a missing one shows at
#    startup: status 2, since a restart won't find it either. A compositor
#    that isn't there gives status 1: it may be there after a restart.
#    The dev shell's LD_LIBRARY_PATH is the only way a cargo build finds the
#    library; a packaged binary (BIN=…) finds it through its RUNPATH, which
#    can't be hidden, so this case is skipped for it, and says so.
if readelf -d "$BIN" | grep -q 'RUNPATH.*wayland'; then
  echo "skip: no Wayland library ($BIN finds it through its RUNPATH)"
else
  LD_LIBRARY_PATH= start_popup
  wait_exit "no Wayland library"
  (( EXIT_STATUS == 2 )) || fail "no Wayland library: expected exit status 2, got $EXIT_STATUS"
  grep -qF "cannot load libwayland-client" "$WORK/popup.log" ||
    fail "no Wayland library: error doesn't say what is missing: $(cat "$WORK/popup.log")"
  echo "ok: refuses to start without libwayland-client"
fi
WAYLAND_DISPLAY=wayland-cablegram-none start_popup
wait_exit "no compositor"
(( EXIT_STATUS == 1 )) || fail "no compositor: expected exit status 1, got $EXIT_STATUS"
grep -qF "cannot reach the compositor" "$WORK/popup.log" ||
  fail "no compositor: error doesn't say so: $(cat "$WORK/popup.log")"
echo "ok: exits with status 1 when the compositor isn't there"

#    Without a GPU driver wgpu has no adapter, and without a font there is
#    nothing to draw the text with: either stops it at startup with status 2
#    and says what to install, rather than at the first plug. No Vulkan
#    driver files and no EGL vendor files hide every driver.
VK_DRIVER_FILES=/nonexistent VK_ICD_FILENAMES=/nonexistent __EGL_VENDOR_LIBRARY_FILENAMES=/nonexistent \
  start_popup
wait_exit "no GPU driver"
(( EXIT_STATUS == 2 )) || fail "no GPU driver: expected exit status 2, got $EXIT_STATUS"
grep -qF "no Vulkan or OpenGL (EGL) driver found" "$WORK/popup.log" ||
  fail "no GPU driver: error doesn't say what is missing: $(cat "$WORK/popup.log")"
echo "ok: refuses to start without a GPU driver"
mkdir -p "$WORK/no-fonts"
printf '<?xml version="1.0"?>\n<fontconfig><dir>%s</dir></fontconfig>\n' "$WORK/no-fonts" >"$WORK/no-fonts.conf"
FONTCONFIG_FILE=$WORK/no-fonts.conf start_popup
wait_exit "no font"
(( EXIT_STATUS == 2 )) || fail "no font: expected exit status 2, got $EXIT_STATUS"
grep -qF "no font: fontconfig matches nothing for sans-serif" "$WORK/popup.log" ||
  fail "no font: error doesn't say what is missing: $(cat "$WORK/popup.log")"
echo "ok: refuses to start without a font"
#    The card's font is the one fontconfig picks for sans-serif, with the
#    configuration's rules applied: here one that prefers a serif face.
cat >"$WORK/serif.conf" <<EOF
<?xml version="1.0"?>
<fontconfig>
  <dir>$CABLEGRAM_E2E_FONTS</dir>
  <alias binding="strong"><family>sans-serif</family><prefer><family>DejaVu Serif</family></prefer></alias>
</fontconfig>
EOF
FONTCONFIG_FILE=$WORK/serif.conf start_popup
wait_for_log "cablegram: ready" >/dev/null
grep -qF "cablegram: font: DejaVu Serif (" "$WORK/popup.log" ||
  fail "font rules: the popup didn't take fontconfig's sans-serif: $(cat "$WORK/popup.log")"
stop_popup
echo "ok: the card's font follows fontconfig's rules for sans-serif"

start_popup
wait_for_log "cablegram: ready" >/dev/null
grep -qF "cablegram: font: Fira Sans (" "$WORK/popup.log" ||
  fail "card font: expected the dev shell's Fira Sans: $(cat "$WORK/popup.log")"
grim "$OUT/idle.png"

# 1. A USB4 display that charges the laptop, on port1 (left edge).
plug_display
shot_card display "port1: 40 Gb/s | Display 27 · USB4 · 2 × 20 Gb/s | Charging at 90 W"
expect_card display left
expect_none display right

# 2. Still there shortly before its 4 s are up; gone once they and the
#    slide-out have passed. It leaves by sliding off the screen edge, not by
#    fading where it stood: screenshots taken back to back during the
#    slide-out must catch it partly drawn and cut off by the edge (its
#    leftmost changed column at the edge, 14 px left of where it stood).
sleep_until "$(echo "$LAST_SHOWN_AT + $VISIBLE_FOR - 0.5" | bc -l)"
grim "$OUT/display-still.png"
expect_card display-still left
region=$(measure_all "$OUT/idle.png" left)
sleep_until "$(echo "$LAST_SHOWN_AT + $VISIBLE_FOR" | bc -l)"
shots=()
while (( $(echo "$(now) < $LAST_SHOWN_AT + $VISIBLE_FOR + $SLIDE_OUT" | bc -l) )); do
  shot="$OUT/leaving-${#shots[@]}.png"
  grim -g "$region" "$shot"
  shots+=("$shot")
done
sleep_until "$(echo "$LAST_SHOWN_AT + $VISIBLE_FOR + $SLIDE_OUT + $SETTLE_FRAME" | bc -l)"
grim "$OUT/display-hidden.png"
expect_none display-hidden left
full=$(changed display left)
leaving=$(measure_all "$OUT/idle.png" left "${shots[@]}" |
  awk -v full="$full" '$1 > 0 && $1 < full * 9 / 10 && $4 == 0' | wc -l)
(( leaving > 0 )) || fail "leaving: no shot caught the card partly off the left edge ($(measure_all "$OUT/idle.png" left "${shots[@]}" | tr '\n' ';'))"
echo "ok: the display's card slides off the screen edge ($leaving of ${#shots[@]} shots on the way)"
unplug_display

# 3. A USB 2 stick on port0 (right edge, from the config file). Its window was hidden
#    before, so this also checks the slide-in plays: a sixth of the way in
#    (the slide eases out, so most of the card is already in by half),
#    only part of the card is drawn, and it comes in sideways from the
#    edge: narrower than the whole card. (Its slot opens at the same time,
#    so it is shorter too; a card that only rose out of its slot would be
#    as wide as the whole card.) Before the port's reading settles, nothing
#    shows: 1 s after the plug is half the quiet time.
plug_stick
plugged_at=$(now)
sleep_until "$(echo "$plugged_at + $QUIET / 2" | bc -l)"
grim "$OUT/stick-settling.png"
expect_none stick-settling right
grep -qF "port0:" "$WORK/popup.log" && fail "stick-settling: a card before the reading settled: $(grep -F "port0:" "$WORK/popup.log")"
shot_card stick "port0: 480 Mb/s | Backup Stick · USB 2.0" stick-sliding
expect_card stick right
expect_none stick left
full=$(changed stick right)
part=$(changed stick-sliding right)
(( part > 0 && part < full * 9 / 10 )) || fail "stick-sliding: expected a partly drawn card mid-slide, $part px of $full"
full_w=$(width stick right)
part_w=$(width stick-sliding right)
(( part_w < full_w * 9 / 10 )) ||
  fail "stick-sliding: expected the card to come in sideways, $part_w columns mid-slide of $full_w"
echo "ok: stick slides in from the edge ($part of $full px drawn early in the slide, ${part_w} of $full_w columns)"

# 4. Unplugging hides it: the card is gone before its own 4 s since it was
#    shown are up, so it can't have been its timer.
unplug_stick
unplugged_at=$(now)
until grim "$OUT/unplugged.png" && (( $(changed unplugged right) == 0 )); do
  (( $(echo "$(now) < $unplugged_at + $WAIT_LIMIT" | bc -l) )) || fail "unplugged: card still on the right edge"
  sleep 0.05
done
gone_at=$(now)
(( $(echo "$gone_at < $LAST_SHOWN_AT + $VISIBLE_FOR" | bc -l) )) ||
  fail "unplugged: card went $(echo "$gone_at - $LAST_SHOWN_AT" | bc -l)s after it was shown, as if on its timer"
echo "ok: unplugged card gone $(echo "$gone_at - $unplugged_at" | bc -l)s after the unplug, before its timer"
alive
stop_popup

# 5. Two ports on the same edge stack their cards: the display, then the
#    stick a moment later, as a person would plug them. The cards differ in
#    width, so the check is on height: two cards stand taller than one.
#    --side port0=left wins over the config file's right.
region=$(measure_all "$OUT/idle.png" left)
start_popup --side port0=left
wait_for_log "cablegram: ready" >/dev/null
plug_display
display_at=$(wait_for_log "port1: 40 Gb/s")
sleep_until "$(echo "$display_at + $PLUG_LOOKBACK" | bc -l)"
plug_stick
shot_card stacked "port0: 480 Mb/s"
#    Then unplugging the display, whose card is at the bottom, slides its
#    card out and closes its slot: the stick's card above glides down by the
#    display card's height and the gap. The display is unplugged right after
#    the shot, well before its own card's 4 s are up, so the glide comes
#    from the unplug; everything is measured afterwards from the saved
#    shots. Screenshots taken back to back must catch the stick's card (the
#    topmost changed row) partway: a jump would show it only at its old
#    place and its new one. They cover only the region `measure_all`
#    compares, which keeps each one quick, and run until the stick's card's
#    own 4 s are up: the refresh, the slide-out (300 ms) and the slot
#    closing (150 ms) take a fraction of that.
unplug_display
shots=()
while (( $(echo "$(now) < $LAST_SHOWN_AT + $VISIBLE_FOR" | bc -l) )); do
  shot="$OUT/reflow-${#shots[@]}.png"
  grim -g "$region" "$shot"
  shots+=("$shot")
done
expect_card stacked left
expect_none stacked right
grep -q "port1: 90 W" "$WORK/popup.log" && fail "stacked: the display's devices moved to the stick's card"
single=$(height display left)
both=$(height stacked left)
(( both > single * 3 / 2 )) || fail "stacked: expected two cards on the left, $both rows tall vs $single for one"
echo "ok: stacked shows two cards on the left edge ($both rows tall, one card $single)"
start_top=$(top stacked left)
end_top=$(( start_top + single + CARD_GAP ))
rows=$(measure_all "$OUT/idle.png" left "${shots[@]}" | cut -d' ' -f2)
final=$(tail -1 <<<"$rows")
(( final >= end_top - 2 && final <= end_top + 2 )) || fail "reflow: the stick's card ended with its top at row $final, expected $end_top (rows: $(tr '\n' ' ' <<<"$rows"))"
between=$(awk -v lo="$start_top" -v hi="$end_top" '$1 > lo + 2 && $1 < hi - 2' <<<"$rows" | wc -l)
(( between > 0 )) || fail "reflow: the stick's card never sat between row $start_top and $end_top; it jumped (rows: $(tr '\n' ' ' <<<"$rows"))"
echo "ok: the stick's card glides down after the display's slides out ($between of ${#shots[@]} shots on the way)"
alive
stop_popup

# 6. A card shown after another on the same edge has left sits at the
#    bottom edge, as a lone card does: the card that left leaves no gap.
#    port0's card goes above port1's in the column, so a gap would lift it.
#    The stick is plugged so that its card shows as soon as the display's
#    has slid out (its quiet time earlier), while the edge's surface may
#    still be closing: the case where a stale slot or surface could show.
unplug_stick
start_popup --side port0=left
wait_for_log "cablegram: ready" >/dev/null
plug_display
shot_card display-again "port1: 40 Gb/s"
display_at=$LAST_SHOWN_AT
sleep_until "$(echo "$display_at + $VISIBLE_FOR + $SLIDE_OUT + $SETTLE_FRAME - $QUIET" | bc -l)"
plug_stick
shot_card after-leave "port0: 480 Mb/s"
(( $(echo "$LAST_SHOWN_AT < $display_at + $VISIBLE_FOR + $SLIDE_OUT + $SLIDE_IN" | bc -l) )) ||
  fail "after-leave: the stick's card showed long after the display's had left, so this step didn't cover its leaving"
lone=$(bottom display left)
after=$(bottom after-leave left)
(( after >= lone - 2 && after <= lone + 2 )) || fail "after-leave: card bottom at row $after, a lone card's at $lone"
echo "ok: a card shown after another left sits at the bottom edge (row $after, lone card $lone)"
#    Nor does the wider display card leave its width behind: the stick's
#    card is as wide as it was alone in step 3.
narrow=$(width after-leave left)
(( narrow >= full_w - 2 && narrow <= full_w + 2 )) ||
  fail "after-leave: the stick's card is $narrow columns wide, alone it was $full_w: the card that left still widens the edge"
echo "ok: a card shown after a wider one left keeps its own width ($narrow columns)"
alive
stop_popup
unplug_display
unplug_stick

# 7. A hub on one port shows its own card, with its own link, and one card
#    for each drive holding a medium; its empty card reader and its keyboard
#    get none. Three cards stand taller than the lone stick card of step 3,
#    on the same edge. A stick plugged into the hub after the port's update
#    window still gets a card: the USB tree places it, not the plug's
#    timing. Unplugging the hub takes that card away before its timer.
start_popup --side port0=right
wait_for_log "cablegram: ready" >/dev/null
plug_hub
shot_card hub "port0 2-2.2: 5 Gb/s | Pocket SSD"
hub_at=$LAST_SHOWN_AT
for line in "port0: 5 Gb/s | Travel Hub" "port0 2-2.1: 480 Mb/s | Backup Stick · USB 2.0"; do
  grep -qF -- "$line" "$WORK/popup.log" || fail "hub: no card \"$line\" (log: $(cat "$WORK/popup.log"))"
done
if grep -qE "SD Reader|Keyboard" "$WORK/popup.log"; then
  fail "hub: a card for the reader or the keyboard: $(grep -E "SD Reader|Keyboard" "$WORK/popup.log")"
fi
expect_card hub right
# Each card has one line, as the stick's has. With one card's height h and
# the 8 px gap (view/mod.rs CARD_GAP), two cards are 2h + 8 and three are
# 3h + 16; h is about 62 rows, so 2.5 h lies between them.
single=$(height stick right)
group=$(height hub right)
(( group > single * 5 / 2 )) || fail "hub: expected three cards on the right, $group rows tall vs $single for one"
echo "ok: a hub shows its card and one per drive ($group rows tall, one card $single), none for its reader or keyboard"
# The plug was read before its cards were logged, so its window is over by
# then. Rewriting the report makes the popup read again.
sleep_until "$(echo "$hub_at + $UPDATE_WINDOW" | bc -l)"
usb_device 2-2.5 "Travel Stick" 00 08 480
disk 2-2.5 31277232
report port0 '{"state":"no_power_delivery","role":"source","mode":"default"}'
shot_card hub-hotplug "port0 2-2.5: 480 Mb/s | Travel Stick · USB 2.0"
expect_card hub-hotplug right
late=$(height hub-hotplug right)
(( late < single * 3 / 2 )) || fail "hub-hotplug: expected the stick's card alone, $late rows tall vs $single for one"
echo "ok: a stick plugged into the hub after the update window gets its own card"
unplug_hub
unplugged_at=$(now)
until grim "$OUT/hub-unplugged.png" && (( $(changed hub-unplugged right) == 0 )); do
  (( $(echo "$(now) < $unplugged_at + $WAIT_LIMIT" | bc -l) )) || fail "hub-unplugged: card still on the right edge"
  sleep 0.05
done
(( $(echo "$(now) < $LAST_SHOWN_AT + $VISIBLE_FOR" | bc -l) )) ||
  fail "hub-unplugged: the stick's card went only after its 4 s, as if on its timer"
echo "ok: unplugging the hub removes the stick's card, before its timer"
alive
stop_popup

# 8. A hub that was plugged in before the popup started gets no cards, nor
#    do the drives already in it, but a stick plugged into it later does: the
#    popup keeps track of what was there at startup. The kernel links the
#    hub's root-hub port to port0 (its `connector` link), so its cards are
#    port0's; without the link they would be its USB socket's.
plug_hub
hub_port=$SYSFS/bus/usb/devices/usb2/2-0:1.0/usb2-port2
ln -s "$SYSFS/class/typec/port0" "$hub_port/connector"
start_popup --side port0=right
wait_for_log "cablegram: ready" >/dev/null
usb_device 2-2.5 "Travel Stick" 00 08 480
disk 2-2.5 31277232
report port0 '{"state":"no_power_delivery","role":"source","mode":"default"}'
shot_card startup-hub "port0 2-2.5: 480 Mb/s | Travel Stick · USB 2.0"
expect_card startup-hub right
if grep -E "^cablegram: port0(:| 2-2\.[1-4]:)" "$WORK/popup.log"; then
  fail "startup-hub: a card for what was plugged in at startup"
fi
echo "ok: a stick plugged into a hub that was there at startup gets a card, and nothing else does"
unplug_hub
rm "$hub_port/connector"
alive
stop_popup

# 9. A USB-A socket. A drive in it, with no Type-C plug, gets its own card,
#    named after the socket. The socket is a USB 3 pair the kernel joins as
#    peers: usb3-port6 on the USB 2 bus, which names it, and usb2-port7 on
#    the USB 3 bus. The firmware says left; --side names the socket by its
#    USB 3 half, so the card shows on the right. Taking the drive out takes
#    the card away before its timer.
for f in idVendor:1d6b idProduct:0002 bDeviceClass:09 speed:480; do
  attr "$SYSFS/bus/usb/devices/usb3" "${f%%:*}" "${f#*:}"
done
usb2_half=$SYSFS/bus/usb/devices/usb3/3-0:1.0/usb3-port6
usb3_half=$SYSFS/bus/usb/devices/usb2/2-0:1.0/usb2-port7
attr "$usb2_half" connect_type hotplug
attr "$usb3_half" connect_type hotplug
attr "$usb2_half/physical_location" horizontal_position left
ln -s "$usb3_half" "$usb2_half/peer"
ln -s "$usb2_half" "$usb3_half/peer"
start_popup --side port0=right --side usb2-port7=right
wait_for_log "cablegram: ready" >/dev/null
usb_device 2-7 "Socket Drive" 00 08 5000
disk 2-7 1953525168
# Nothing else changes in this step; rewriting a report makes the popup read.
report port0 '{"state":"disconnected"}'
shot_card socket "usb3-port6: 5 Gb/s | Socket Drive"
expect_card socket right
expect_none socket left
rm -r "$SYSFS/bus/usb/devices/2-7"
report port0 '{"state":"disconnected"}'
removed_at=$(now)
until grim "$OUT/socket-removed.png" && (( $(changed socket-removed right) == 0 )); do
  (( $(echo "$(now) < $removed_at + $WAIT_LIMIT" | bc -l) )) || fail "socket-removed: card still on the right edge"
  sleep 0.05
done
(( $(echo "$(now) < $LAST_SHOWN_AT + $VISIBLE_FOR" | bc -l) )) ||
  fail "socket-removed: the card went only after its 4 s, as if on its timer"
echo "ok: a drive in a USB-A socket gets a card on the socket's side, gone when it is taken out"
alive
stop_popup

# 10. Blur. Sway has no ext-background-effect-v1, so asking for blur there
#    must say why it can't and still draw the card.
start_popup --side port0=left --blur
wait_for_log "drawing the cards without blur: the compositor has no ext_background_effect_manager_v1" >/dev/null
plug_stick
shot_card blur-on-sway "port0: 480 Mb/s"
expect_card blur-on-sway left
echo "ok: --blur on sway says the compositor can't blur, and still shows the card"
stop_popup
unplug_stick

#    niri, nested in the headless sway, has the protocol: with --blur, the
#    popup must hand it a blur region for the card's surface (libwayland logs
#    `set_blur_region(wl_region#…)`); without --blur, never. The check reads
#    the protocol log, since a solid background shows no blur. niri renders
#    with EGL, which LIBGL_ALWAYS_SOFTWARE points at Mesa's software driver:
#    the headless session has no GPU.
: >"$WORK/niri.kdl"
LIBGL_ALWAYS_SOFTWARE=1 niri -c "$WORK/niri.kdl" >"$WORK/niri.log" 2>&1 &
NIRI_PID=$!
NIRI_DISPLAY=
for _ in $(seq 50); do
  NIRI_DISPLAY=$(cd "$XDG_RUNTIME_DIR" && ls wayland-* 2>/dev/null | grep -v lock | grep -vx "$WAYLAND_DISPLAY" | head -1) || true
  [[ -n "$NIRI_DISPLAY" ]] && break
  sleep 0.1
done
[[ -n "$NIRI_DISPLAY" ]] || fail "niri did not start (see $WORK/niri.log)"
# Plugs the stick into a popup on niri and keeps its protocol log as $1.log.
protocol_log() { # name extra-args...
  local name=$1
  shift
  WAYLAND_DISPLAY=$NIRI_DISPLAY WAYLAND_DEBUG=1 start_popup --side port0=left "$@"
  wait_for_log "cablegram: ready" >/dev/null
  plug_stick
  wait_for_log "port0: 480 Mb/s" >/dev/null
  # The region is sent with a frame of the slide-in.
  sleep "$SLIDE_IN"
  alive
  stop_popup
  unplug_stick
  cp "$WORK/popup.log" "$WORK/$name.log"
}
protocol_log niri-blur --blur
if grep -q "without blur" "$WORK/niri-blur.log"; then
  fail "niri-blur: $(grep "without blur" "$WORK/niri-blur.log")"
fi
grep -q 'set_blur_region(wl_region#' "$WORK/niri-blur.log" || fail "niri-blur: the popup sent niri no blur region"
echo "ok: --blur on niri gives the card's surface a blur region"
protocol_log niri-plain
if grep -q 'set_blur_region(wl_region#' "$WORK/niri-plain.log"; then
  fail "niri-plain: the popup sent a blur region without --blur"
fi
echo "ok: without --blur, no blur region"
kill "$NIRI_PID"
wait "$NIRI_PID" 2>/dev/null || true
NIRI_PID=

# 11. Monitors. Every monitor shows the cards, including one plugged in while
#    the popup runs (the headless sway adds a second output on request);
#    --monitor limits them to the named one. Each output is captured on its
#    own (grim -o) against its own idle shot.
# swaymsg finds the headless sway by its IPC socket in our runtime directory.
SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -1)
[[ -n "$SWAYSOCK" ]] || fail "monitors: no sway IPC socket in $XDG_RUNTIME_DIR"
export SWAYSOCK
outputs() {
  local json
  json=$(swaymsg -t get_outputs -r) || fail "monitors: swaymsg failed"
  python3 -c 'import json, sys; print(" ".join(o["name"] for o in json.load(sys.stdin)))' <<<"$json"
}
start_popup --side port0=left
wait_for_log "cablegram: ready" >/dev/null
first=$(outputs)
swaymsg create_output >/dev/null
for _ in $(seq $((WAIT_LIMIT * 20))); do
  [[ $(outputs | wc -w) == 2 ]] && break
  sleep 0.05
done
second=$(outputs | tr ' ' '\n' | grep -vx "$first") || fail "monitors: sway added no second output"
grim -o "$first" "$OUT/idle-first.png"
grim -o "$second" "$OUT/idle-second.png"
plug_stick
shown_at=$(wait_for_log "port0: 480 Mb/s")
sleep_until "$(echo "$shown_at + $SLIDE_IN + $SETTLE_FRAME" | bc -l)"
grim -o "$first" "$OUT/all-first.png"
grim -o "$second" "$OUT/all-second.png"
expect_card all-first left idle-first
expect_card all-second left idle-second
echo "ok: the card shows on every monitor, including one added while the popup runs"
stop_popup
unplug_stick
start_popup --side port0=left --monitor "$second"
wait_for_log "cablegram: ready" >/dev/null
plug_stick
shown_at=$(wait_for_log "port0: 480 Mb/s")
sleep_until "$(echo "$shown_at + $SLIDE_IN + $SETTLE_FRAME" | bc -l)"
grim -o "$first" "$OUT/named-first.png"
grim -o "$second" "$OUT/named-second.png"
expect_none named-first left idle-first
expect_card named-second left idle-second
echo "ok: --monitor $second shows the card there only"
stop_popup
unplug_stick
#    A named monitor plugged in while the popup runs: the compositor
#    announces it before its name (wl_output's `name` event comes after the
#    global), so it must be matched once the name arrives. Sway names
#    headless outputs in order, so the next one's name is known ahead.
third="HEADLESS-$(( $(outputs | wc -w) + 1 ))"
start_popup --side port0=left --monitor "$third"
wait_for_log "cablegram: ready" >/dev/null
before=$(outputs)
swaymsg create_output >/dev/null
for _ in $(seq $((WAIT_LIMIT * 20))); do
  [[ $(outputs | wc -w) == $(( $(wc -w <<<"$before") + 1 )) ]] && break
  sleep 0.05
done
added=$(outputs | tr ' ' '\n' | grep -vxF -f <(tr ' ' '\n' <<<"$before")) || fail "monitors: sway added no third output"
[[ "$added" == "$third" ]] || fail "monitors: sway named the new output $added, not $third"
grim -o "$third" "$OUT/idle-third.png"
plug_stick
shown_at=$(wait_for_log "port0: 480 Mb/s")
sleep_until "$(echo "$shown_at + $SLIDE_IN + $SETTLE_FRAME" | bc -l)"
grim -o "$third" "$OUT/named-hotplug.png"
expect_card named-hotplug left idle-third
echo "ok: --monitor $third picks up that monitor when it is plugged in later"
stop_popup
unplug_stick

# 12. A side set for a port that isn't there yet is kept: when port2
#     appears after startup and a stick is plugged into it, its card shows on
#     that side, and the popup keeps running.
start_popup --side port0=left --side port2=right
wait_for_log "cablegram: ready" >/dev/null
mkdir -p "$SYSFS/class/typec/port2"
attr "$SYSFS/class/typec/port2-partner" type ""
usb_device 2-9 "Late Stick" 00 08 480
report port2 '{"state":"no_power_delivery","role":"source","mode":"default"}'
shot_card late-port "port2: 480 Mb/s | Late Stick · USB 2.0"
expect_card late-port right
expect_none late-port left
alive
echo "ok: a port that appears after startup takes the side set for it"
stop_popup

if [[ -s "$WORK/popup.log" ]]; then echo "popup log:"; cat "$WORK/popup.log"; fi
echo "PASS (screenshots: $OUT)"
