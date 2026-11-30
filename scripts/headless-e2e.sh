#!/usr/bin/env bash
# End-to-end check of the cablegram binary in a headless sway session.
#
# Drives the real binary against a fixture sysfs tree and report directory,
# "plugs" devices by editing them, and checks screenshots: a card must be
# drawn on the expected screen edge after a plug and be gone after the
# hide delay. Exits non-zero on the first failed check. Screenshots are left
# in $OUT for inspection.
#
# Run from the repo root inside `nix-shell`; it fetches sway, grim and
# Pillow itself.
set -euo pipefail

if [[ "${CABLE_E2E_IN_NIX:-}" != 1 ]]; then
  export CABLE_E2E_IN_NIX=1
  exec nix-shell -p sway grim swaybg bc 'python3.withPackages (ps: [ ps.pillow ])' --run "$(printf '%q ' "$0" "$@")"
fi

BIN=${BIN:-target/debug/cablegram}
WORK=${WORK:-$(mktemp -d)}
OUT=${OUT:-$WORK/shots}
SYSFS=$WORK/sysfs
REPORTS=$WORK/reports
# A rerun with the same WORK starts from a clean fixture.
rm -rf "$SYSFS" "$REPORTS" "$OUT"
mkdir -p "$OUT" "$REPORTS"
# The Wayland socket lives here, and Unix socket paths are limited to 108
# bytes (sun_path), so this stays a short temp dir even when WORK is long.
XDG_RUNTIME_DIR=$(mktemp -d)
export XDG_RUNTIME_DIR

cleanup() {
  [[ -n "${POPUP_PID:-}" ]] && kill "$POPUP_PID" 2>/dev/null || true
  [[ -n "${SWAY_PID:-}" ]] && kill "$SWAY_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; echo "screenshots: $OUT" >&2; exit 1; }

attr() { mkdir -p "$1"; printf '%s\n' "$3" > "$1/$2"; }

# --- fixture: two Type-C ports, one USB root hub, a USB4 host router -------
for p in port0 port1; do attr "$SYSFS/class/typec/$p" power_role "[sink]"; done
attr "$SYSFS/class/typec/port1/physical_location" horizontal_position left
attr "$SYSFS/class/typec/port0/physical_location" horizontal_position center
for f in idVendor:1d6b idProduct:0003 bDeviceClass:09 speed:10000; do
  attr "$SYSFS/bus/usb/devices/usb2" "${f%%:*}" "${f#*:}"
done
attr "$SYSFS/bus/thunderbolt/devices/0-0" generation 4

usb_device() { # bus_port product device_class interface_class speed
  local d=$SYSFS/bus/usb/devices/$1
  attr "$d" idVendor 1234; attr "$d" idProduct 5678
  attr "$d" bDeviceClass "$3"; attr "$d" product "$2"; attr "$d" speed "$5"
  attr "$d/$1:1.0" bInterfaceClass "$4"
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

shot() { sleep "$2"; grim "$OUT/$1.png"; }

# Counts pixels that differ from the idle screenshot inside a region of the
# screen: left or right third, bottom 400 px. A card is about 260 × 60 px;
# its dark fill differs from the background by about 27 luminance levels,
# so any difference above 8 counts.
changed() { # shot side
  python3 - "$OUT/idle.png" "$OUT/$1.png" "$2" <<'EOF'
import sys
from PIL import Image, ImageChops
idle, now, side = Image.open(sys.argv[1]).convert("RGB"), Image.open(sys.argv[2]).convert("RGB"), sys.argv[3]
w, h = idle.size
box = (0, h - 400, w // 3, h) if side == "left" else (w - w // 3, h - 400, w, h)
diff = ImageChops.difference(idle.crop(box), now.crop(box)).convert("L").point(lambda v: 255 if v > 8 else 0)
print(diff.histogram()[255])
EOF
}
expect_card() { # shot side
  local n; n=$(changed "$1" "$2")
  (( n > 5000 )) || fail "$1: expected a card on the $2 edge, $n pixels changed"
  echo "ok: $1 shows a card on the $2 edge ($n px)"
}
expect_none() { # shot side
  local n; n=$(changed "$1" "$2")
  (( n == 0 )) || fail "$1: expected nothing on the $2 edge, $n pixels changed"
  echo "ok: $1 has nothing on the $2 edge"
}

# --- run -------------------------------------------------------------------
# Timing, from the popup's constants:
# - A card is logged when shown, then slides in over 300 ms (ui.rs
#   SLIDE_IN_MS). SETTLE_FRAME adds 50 ms, three frames of the headless
#   output's 60 Hz, for the last frame to reach the screenshot.
# - It hides 4 s after it was shown (tracker.rs VISIBLE_FOR), then fades
#   over 350 ms (FADE_OUT_MS).
# - Waits for the popup's log poll every 10 ms (well under the 300 ms
#   slide, so the halfway-in check samples early enough), up to WAIT_LIMIT: a bound
#   for a refresh (100 ms debounce plus a sysfs read), not a timing claim.
SLIDE_IN=0.3
SETTLE_FRAME=0.05
VISIBLE_FOR=4
FADE_OUT=0.35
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

start_popup() { # extra args...
  : >"$WORK/popup.log"
  # Headless sway renders with pixman, so there is no GPU for GTK's Vulkan
  # renderer.
  GSK_RENDERER=cairo "$BIN" --sysfs-root "$SYSFS" --report-dir "$REPORTS" "$@" >>"$WORK/popup.log" 2>&1 &
  POPUP_PID=$!
}
stop_popup() { kill "$POPUP_PID"; wait "$POPUP_PID" 2>/dev/null || true; }
alive() { kill -0 "$POPUP_PID" 2>/dev/null || fail "cablegram exited: $(cat "$WORK/popup.log")"; }

plug_display() { # on port1
  attr "$SYSFS/class/typec/port1-partner" type ""
  attr "$SYSFS/bus/thunderbolt/devices/0-1" generation 4
  attr "$SYSFS/bus/thunderbolt/devices/0-1" device_name "Display 27"
  attr "$SYSFS/bus/thunderbolt/devices/0-1" vendor_name Acme
  attr "$SYSFS/bus/thunderbolt/devices/0-1" rx_speed "20.0 Gb/s"
  attr "$SYSFS/bus/thunderbolt/devices/0-1" rx_lanes 2
  usb_device 2-3 "Display Hub" 09 09 10000
  report port1 '{"state":"contract","role":"sink",
    "contract":{"object_position":4,"voltage_mv":20000,"current_ma":4500},
    "source_pdos":[{"type":"fixed","voltage_mv":20000,"max_current_ma":4500}]}'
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

# 0. port1 takes the firmware's "left"; port0's firmware says "center", so
#    without an override the popup must refuse to start and say what to set.
start_popup
for _ in $(seq $((WAIT_LIMIT * 20))); do kill -0 "$POPUP_PID" 2>/dev/null || break; sleep 0.05; done
if kill -0 "$POPUP_PID" 2>/dev/null; then fail "popup still running although port0 has no side"; fi
grep -q -- "--side port0=left" "$WORK/popup.log" || fail "startup error doesn't name the fix: $(cat "$WORK/popup.log")"
echo "ok: refuses to start without a side for port0"

start_popup --side port0=right
wait_for_log "cablegram: ready" >/dev/null
grim "$OUT/idle.png"

# 1. A USB4 display that charges the laptop, on port1 (left edge).
plug_display
shot_card display "port1: 40 Gb/s | Display 27 · USB4 · charging at 90 W"
expect_card display left
expect_none display right

# 2. Still there shortly before its 4 s are up; gone once they and the fade
#    have passed.
sleep_until "$(echo "$LAST_SHOWN_AT + $VISIBLE_FOR - 0.5" | bc -l)"
grim "$OUT/display-still.png"
expect_card display-still left
sleep_until "$(echo "$LAST_SHOWN_AT + $VISIBLE_FOR + $FADE_OUT + $SETTLE_FRAME" | bc -l)"
grim "$OUT/display-hidden.png"
expect_none display-hidden left

# 3. A USB 2 stick on port0 (right edge, from --side). Its window was hidden
#    before, so this also checks the slide-in plays: a sixth of the way in
#    (the revealer eases out, so most of the card is already in by half),
#    only part of the card is drawn.
plug_stick
shot_card stick "port0: 480 Mb/s | Backup Stick · USB 2.0 · 100 GB in about 42 min" stick-sliding
expect_card stick right
expect_none stick left
full=$(changed stick right)
part=$(changed stick-sliding right)
(( part > 0 && part < full * 9 / 10 )) || fail "stick-sliding: expected a partly drawn card mid-slide, $part px of $full"
echo "ok: stick slides in ($part of $full px drawn early in the slide)"

# 4. Unplugging hides it well before its 4 s are up.
unplug_stick
unplugged_at=$(now)
until grim "$OUT/unplugged.png" && (( $(changed unplugged right) == 0 )); do
  (( $(echo "$(now) < $unplugged_at + $WAIT_LIMIT" | bc -l) )) || fail "unplugged: card still on the right edge"
  sleep 0.05
done
took=$(echo "$(now) - $unplugged_at" | bc -l)
(( $(echo "$took < $VISIBLE_FOR" | bc -l) )) || fail "unplugged: card took ${took}s to go, as if it waited for its timer"
echo "ok: unplugged card gone after ${took}s"
alive
stop_popup

# 5. Two ports on the same edge stack their cards. The display stays plugged
#    across the restart, so it is unplugged and replugged, then the stick
#    follows a moment later, as a person would plug them.
start_popup --side port0=left
wait_for_log "cablegram: ready" >/dev/null
unplug_display
# Five debounce periods (5 × 100 ms): the popup must read the port as
# unplugged before the replug, or it sees no new plug.
sleep 0.5
plug_display
wait_for_log "port1: 40 Gb/s" >/dev/null
plug_stick
shot_card stacked "port0: 480 Mb/s"
expect_card stacked left
single=$(changed display left)
both=$(changed stacked left)
(( both > single * 3 / 2 )) || fail "stacked: expected two cards on the left, $both px vs $single for one"
echo "ok: stacked shows two cards on the left edge ($both px)"
alive

if [[ -s "$WORK/popup.log" ]]; then echo "popup log:"; cat "$WORK/popup.log"; fi
echo "PASS (screenshots: $OUT)"
