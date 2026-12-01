# Decisions

## 2026-11-30: Read charger power profiles through a root helper using UCSI debugfs

**What:** A root service sends fixed UCSI read commands (`GET_PDOS`, `GET_CONNECTOR_STATUS`) through `/sys/kernel/debug/usb/ucsi/<dev>/command` and `response`, and gives the decoded results to the unprivileged popup. Packaged as a NixOS module (helper) and a Home Manager module (popup).

**Why:** On the test laptop the UCSI firmware reports `features = 0x0000`, so the kernel never reads the charger's profiles, and sysfs shows `voltage_now = 0` and no `source-capabilities`. Sent through debugfs, `GET_PDOS` still returns the profiles (5 V/9 V/15 V at 3 A, 20 V at 4.5 A). Evidence: `docs/hardware-findings.md`.

**Rejected:**
- *A kernel patch that skips the `UCSI_CAP_PDO_DETAILS` check for this laptop.* It would fix sysfs for every tool, but users would have to build a custom kernel. The user chose the helper because it fits a NixOS module.
- *Guessing the voltage from `current_now`.* 4.5 A doesn't determine the voltage.

## 2026-12-01: Card placement comes from a per-port side setting, not firmware

**What:** Each card goes on the left or right screen edge, near the bottom, and cards stack when several ports are in use. The firmware's `physical_location` horizontal value is the default; the Home Manager module can override it per port.

**Why:** On the test laptop, every USB port's `physical_location` reads `left/upper`, including hardwired internal ones like the camera, so the values are placeholders. The user confirmed both USB-C ports are on the left. CablePeek also places cards near the bottom, where the ports are, and only uses left/right and front/back for placement (`App.swift`, `Overlay.frame`).

**Rejected:** Using `vertical_position` for height: it carries no information here.

## 2026-12-01: Devices that appear right after a plug are attributed to that port

**What:** USB and USB4 devices that show up while a port's card is open belong to that port.

**Why:** sysfs has no link between Type-C ports and USB/USB4 devices on the test laptop: no `connector` symlinks, and the ACPI paths differ (`UBTC.CR03` vs `TXHC.RHUB.SS03`). The guess is only wrong when two things are plugged into different ports within the same few seconds. Power numbers aren't affected, since the helper reads them per port.

**Rejected:** Showing no devices per port, which would lose the headline speed that is CablePeek's main point.

## 2026-12-01: "Plugged in" means a Type-C partner is present, in both processes

**What:** `cablegram_powerd::is_plugged` (partner present) is the one rule. The helper and the popup both call it.

**Why:** The popup used usbeehive's `is_connected()` (partner or cable) and the helper used partner only. A cable with nothing on the far end would open a card whose report stays "disconnected" (both thermos reviews; checked in usbeehive 0.12.1 `typec.rs:170`).

**Rejected:** Partner-or-cable: the UCSI firmware's connected bit, which the helper cross-checks against, follows the partner.

## 2026-12-01: Report files are named after their port and rewritten on every refresh; the popup ignores reports older than the plug

**What:**
- `/run/cablegram/<port>.json` holds only the port's `PortPower`. The file name is the port; `report_path` and `report_port` are the single home for that rule.
- The helper rewrites every report after every uevent burst, but logs an error only when it first appears.
- The popup treats a report written before its last reading that showed the port unplugged as missing.

**Why:** After a quick swap of chargers, the old charger's report is still on disk and its contract would show on the new plug's card. The file's modification time tells the popup which plug a report belongs to. An unplug and replug inside one debounce leaves the contents unchanged, so the file must be rewritten anyway to get a fresh time. The cut-off is the last unplugged reading, not the moment the popup noticed the plug: the helper can write its report before the popup's debounced reading, which the headless e2e test caught.

**Rejected:**
- A sequence number or timestamp inside the report: the file time already carries it.
- Writing only on change: it breaks the freshness rule above.

## 2026-12-01: Devices that appear up to 1 s before a plug count for it

Extends "Devices that appear right after a plug are attributed to that port".

**What:** A device not yet claimed by any plug, that appeared at most `PLUG_LOOKBACK` (1 s) before a plug, belongs to that plug. Two plugs in the same reading can't be told apart; the devices go to one of them.

**Why:** USB enumeration and Type-C partner registration are separate kernel paths, so a reading can see the device before the partner (bug review, reproduced with the tracker). 1 s is a chosen bound, not a measurement; `udevadm monitor` during real plugs would measure the gap.

## 2026-12-01: cablegram-powerd waits for ports instead of failing, and serialises debugfs access with a lock

**What:**
- The helper rediscovers ports on every refresh, and fails at startup only when `/sys/kernel/debug` can't be read (not root, or debugfs not mounted).
- Each command and its response are written and read under an exclusive lock on the debugfs `command` file.

**Why:**
- At boot the helper can start before the UCSI driver registers its ports. It used to exit, and with systemd's default start limit it then gave up for good.
- The kernel keeps one response slot per UCSI device (`struct ucsi_debugfs_entry`), so a manual `cablegram-powerd --once` next to the service could read the service's answer.

## 2026-12-01: A device belongs to the latest plug whose window covers its appearance

Replaces "Devices that appear up to 1 s before a plug count for it".

**What:** Each device that appeared after startup belongs to the latest plug whose window, from `PLUG_LOOKBACK` (1 s) before the plug to `UPDATE_WINDOW` (8 s) after it, contains the moment the device was first read. This is computed every time a card is drawn, from when each device appeared and when each port was plugged; nothing is claimed ahead of time.

**Why:** With claiming ahead of time, a device that enumerated while one port's window was open went to that port, even when another port's partner registered 300 ms later (second bug review, reproduced with the tracker). The rule above gives it to the later plug, and the tracker no longer needs claimed/unclaimed bookkeeping.

**Known limit:** Two plugs in the same reading, or a device appearing more than 1 s before its partner registers, are still attributed wrongly.

## 2026-12-01: Report freshness relies on file times being later than the popup's previous reading

Clarifies "Report files are named after their port…".

The rule compares a report's modification time with the popup's last reading that showed the port unplugged. File systems stamp new files from a coarse clock (tmpfs: the last timer tick, 1–4 ms), so a report written within a few ms after a reading can carry a time before it. Real reports come at least the helper's 500 ms debounce after a plug, so this only bit the fixture tests, which now set the file time explicitly. A report whose time can't be placed on the monotonic clock (future time, or older than the clock) counts as missing until the helper rewrites it.

## 2026-12-01: cablegram-powerd exits with status 2 when it can't run at all

**What:** Without access to `/sys/kernel/debug`, the helper exits with status 2, and the NixOS module sets `RestartPreventExitStatus=2`. Other failures exit 1 and restart every 5 s.

**Why:** Under kernel lockdown, or without debugfs, retrying never helps. With `RestartSec=5s` the unit would otherwise log the same line every 5 s forever.

## 2026-12-01: The project is called cablegram

**What:** The popup is `cablegram`, and the root helper `cablegram-powerd`. Reports live in `/run/cablegram`, and the layer-shell namespace is `cablegram`. The Nix options are `services.cablegram-powerd` (NixOS) and `services.cablegram` (Home Manager). The repository is `github:yuxqiu/cablegram`.

**Why:** The user wanted a name with some fun to it, like usbeehive. A cablegram is a telegram sent over an undersea cable; here it's a short message about your cable, delivered when you plug in.

**Rejected:**
- "cable": too generic.
- "cable-peek": too close to CablePeek for a separate project.
- plugaboo, whatsupc, snoopc.
- wattson: taken on crates.io.

## 2026-12-01: Use the kernel's port links when present, and skip built-in ports

Extends "A device belongs to the latest plug whose window covers its appearance".

**What:**
- A USB device whose root-hub port has a `connector` link belongs to that Type-C port, and so does everything behind it. So does a USB4 router whose host adapter's `usb4_portN/connector` link exists. Plug timing applies only to devices without such a link.
- Devices on root-hub ports with `connect_type` "hardwired" or "not used" are left out of every card.

**Why:** The kernel link is exact when the firmware provides it, and no Linux tool does better (docs/port-mapping.md). Devices on ports the firmware marks built-in, such as a camera re-enumerating after resume, aren't behind a USB-C port. This is only as accurate as the firmware's `_UPC` data: a port marked "hardwired" by mistake would hide what's plugged into it.

**Rejected, for now:**
- Learning each Type-C port's root-hub port and saving it per machine: it adds state to store and get wrong after firmware updates. Simultaneous plugs haven't been a problem in practice.
- Matching the partner's PD identity: the test laptop's firmware gives none, and a dock's PD vendor often differs from its hub's.

**Limits:** On firmware without the link (the test laptop), simultaneous plugs can still be mixed up. A USB-A port that isn't marked built-in can't be told apart from a USB-C one. Devices added behind a dock later get no card.
