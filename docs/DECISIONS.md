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

The rule compares a report's modification time with the popup's last reading that showed the port unplugged. File systems stamp new files from a coarse clock (tmpfs: the last timer tick, 1–4 ms), so a report written within a few ms after a reading can carry a time before it. Real reports come at least the helper's 500 ms debounce after a plug, so this only bit the fixture tests, which now set the file time explicitly. A report whose file time is in the future counts as missing until the helper rewrites it. A very old one is placed before every plug, so it counts as missing too.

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

## 2026-12-01: No EPR or AVS support for now

**What:** `ucsi` decodes fixed, battery, variable and PPS profiles. The helper never reads EPR (28–48 V) profiles: the kernel's `GET_PDOS` returns standard-range ones only. An EPR contract (object position 8–13, read from the RDO's 4-bit field) therefore points past them and becomes a helper error, as does a contract on an AVS profile (decoded as `OtherAugmented`), which the card shows as "No data".

**Why:**
- The kernel's UCSI `GET_PDOS` reads at most 7 standard-range profiles (`PDO_MAX_OBJECTS`), with no way to ask for EPR ones.
- The test laptop's controller is PD 3.0 (`pd_version 0x0300`), and EPR needs PD 3.1 on both ends. Nothing here could test it.
- With an EPR charger, the laptop still negotiates standard range, which cablegram shows correctly.

**Revisit when:** someone reports an AVS charger showing "No data". Decoding an AVS contract's voltage (25 mV steps in the RDO) is about 20 lines. `usbpd` 3.0.0 (MIT) has a full PDO/RDO decoder, if it's worth its dependency weight by then.

## 2026-12-01: The UCSI debugfs interface is unstable by policy; parse it strictly

**What:** `cablegram-powerd` depends on `/sys/kernel/debug/usb/ucsi/<dev>/{command,response}`, which needs Linux 6.6 or newer (the files first appear in v6.6). `ucsi::Response::parse` accepts only the exact current format, a 16-byte response printed as `0x%016llx%016llx`.

**Why:** debugfs carries no stability promise (`Documentation/filesystems/debugfs.rst`: "intended to not serve as a stable ABI to user space"). The format and the two commands used are unchanged from v6.6 through v6.18. A likely change is a longer response, since UCSI 2.x allows messages up to 256 bytes. Strict parsing turns that into a per-port error ("unexpected debugfs response"): the card shows "No data" for power, and link speeds keep working. It never shows a wrong wattage. The bit layouts decoded from a response (USB-PD PDOs and RDO, UCSI connector status) are fixed by their specifications.

**Rejected:** Accepting longer responses and reading the first 16 bytes. That would hide a format change that might also have moved fields.

## 2026-12-01: Find a port's UCSI connector by its position among the UCSI device's children

**What:** `cablegram-powerd` finds the UCSI connector for a Type-C port by looking for the port's `firmware_node` among the ACPI child devices of the UCSI device. The children are sorted by the hex number in their `device:<hex>` names, and the connector number is the port's 1-based position. If any child has another name (it has a `_HID`), or the port's node isn't a child of the UCSI device's node, the port gets an error. This replaces reading the node's ACPI `_ADR`.

**Why:** It is the kernel's own rule. `ucsi_find_fwnode` (`drivers/usb/typec/ucsi/ucsi.c`, v6.18) gives connector N the N-th child node, in the order `acpi_get_next_subnode` (`drivers/acpi/property.c`) walks them, which is registration order. `acpi_device_set_name` (`drivers/acpi/scan.c`) numbers `_HID`-less devices from one counter in that same order. The kernel never reads `_ADR`, and no spec requires firmware to set it to the connector number. It only happened to match on the test laptop (`port0` = `device:62` → 1, `port1` = `device:63` → 2; `_ADR` 1 and 2). A wrong connector shows the other port's wattage, and the connected/role check in `read_port_power` can't catch that when both ports look the same, for example with two chargers.

**Rejected:**
- `portN` → connector N+1: the `portN` index is shared by every Type-C driver.
- Matching firmware status to sysfs state: it is ambiguous exactly when two ports look the same.

**Limits:** The counter can reuse a freed number after an ACPI hot-remove. That doesn't happen to UCSI connector nodes in practice.

## 2026-12-01: The report contract is its own crate

**What:** `crates/cablegram-report` holds what the helper and the popup share: `PortPower` (the report file's contents), `PortName`, `REPORT_DIR`, report naming and atomic writing. Both binaries depend on it, and neither depends on the other. `cablegram-powerd`'s lib keeps only the helper's own logic.

**Why:** The shared rules used to live in `cablegram-powerd`'s lib, so the popup depended on the helper crate and built its UCSI query logic without using it. Each shared rule still has one home.

**Rejected:** Leaving the shared rules in the helper's lib. It works, but the dependency points from the popup to the helper for no reason.

## 2026-12-01: Each process states its own plug check

Replaces "'Plugged in' means a Type-C partner is present, in both processes".

**What:** The shared `is_plugged` is gone. The helper and the popup each check `partner.is_some()` and say why next to the check. `cablegram-report` no longer depends on usbeehive.

**Why:**
- The two checks answer different questions, which happen to have the same answer under Type-C's definition of attached. The helper compares sysfs with the UCSI connected bit, which follows the partner. The popup decides whether a card opens, and a bare cable shouldn't open one.
- The bug the shared function fixed (a card for a bare cable) is a popup bug on its own. `cable_without_partner_is_not_a_plug` (`crates/cablegram/tests/source.rs`) catches it. A shared function didn't: changing it to `is_connected()` would have broken both sides without a failing test.
- A file-format crate shouldn't change when usbeehive's sysfs model does.

**Rejected:** Keeping the shared function, in the report crate or a crate of its own.

## 2026-12-01: cablegram-powerd checks for debugfs and lockdown before it starts

Refines "cablegram-powerd exits with status 2 when it can't run at all".

**What:** Before its first reading, the helper exits with status 2 if debugfs isn't mounted at `/sys/kernel/debug` (from `/proc/self/mountinfo`), if `/sys/kernel/security/lockdown` names an active mode other than `none`, or if it can't list `/sys/kernel/debug`.

**Why:** Listing `/sys/kernel/debug` alone detected neither case the entry named. The directory is a sysfs mount point that is readable without debugfs mounted, and lockdown refuses to open writable debugfs files (`debugfs_locked_down`, `fs/debugfs/file.c`), not to list them. `LOCKDOWN_DEBUGFS` is an integrity reason (`include/linux/security.h`), so both `integrity` and `confidentiality` block the helper.

**Limit:** Without the lockdown file (no lockdown LSM, or securityfs not mounted), lockdown is taken as off. If it is on after all, each port's report carries the open error.

## 2026-12-01: The popup exits when a port appears after startup

**What:** If a reading contains a Type-C port that has no screen side (it appeared after startup), the popup exits with status 1. The Home Manager service restarts it, and the restart resolves sides again, now including that port.

**Why:** It used to drop the cards of such a port and keep running, so with firmware-provided sides a session that started before the Type-C driver never showed a card. Sides are resolved once because a missing side must fail loudly at startup with the `--side` hint (`placement::resolve_sides`).

**Rejected:** Resolving sides again while running: a port without a firmware side would then need its own error path while running, a second home for the placement rule.

## 2026-12-01: Cards show facts the headline doesn't, built as facts then wording

Replaces the copy-time line from CablePeek (`realMBs`).

**What:**
- The card no longer shows "100 GB in about …". That was the link speed divided by a constant, so it told the user nothing the headline didn't.
- New facts, each shown only when there is data for it:
  - A device that declares USB 3 (bcdUSB, the `version` attribute) on a link below SuperSpeed: "USB 3 drive on a USB 2.0 link", in orange. Something between the two holds it back, usually the cable. The card doesn't guess what.
  - Charger headroom: "Charging at 60 W, charger up to 100 W", when the charger's best fixed profile is above the contract.
  - For USB4 links, the protocol (from the host USB4 port's `link`: `usb4` or `tbt`) and the lanes: "USB4 · 2 × 20 Gb/s".
- `CardFacts::new` decides what is true: the device, at most one link fact and at most one power fact. `CardFacts::render` words it: the device and its link, then the power on its own line. Parts are joined with " · " into lines of at most 44 characters, breaking only between facts, so no fact is split across lines (the user's request). Only a single fact longer than a line, such as a long device name, wraps inside itself, in the label.

**Why:** The user found the copy time not useful and asked for information a user can act on. All three facts come from data the kernel or the helper already reports. bcdUSB says whether a device can run SuperSpeed but not which SuperSpeed rate it reaches, so the card claims only the USB 3 vs USB 2 difference.

**Rejected:**
- Device count behind a dock: only as good as device attribution.
- DisplayPort alt mode: the test laptop's UCSI firmware lists no alt modes.

## 2026-12-01: "USB 3 device on a USB 2.0 link" reads the BOS, not bcdUSB

Corrects "Cards show facts the headline doesn't…", whose premise was wrong.

**What:** A device counts as SuperSpeed-capable when its Binary Object Store (`bos_descriptors`, decoded by usbeehive) has a SuperSpeed capability listing Gen 1, or a SuperSpeedPlus capability. Its bcdUSB (`version`) is no longer read.

**Why:** A USB 3 device running in a USB 2.0 mode must report bcdUSB 2.10 (USB 3.2 §9.6.1; earlier USB 3.0 §9.2.6.6), so bcdUSB can't show it is held back. That is exactly the case the fact exists for, so with bcdUSB it would almost never have fired. The BOS capabilities list what the device supports whatever link it trained. Plenty of USB 2.0 devices publish a BOS too (USB 2.1 devices, such as the test laptop's camera), so the check is for a SuperSpeed capability, not for a BOS. A device whose BOS the kernel skips (`USB_QUIRK_NO_BOS`) counts as USB 2.0: no claim, rather than a wrong one. Found by a fresh thermo review.

## 2026-12-01: The card's USB4 facts describe the router at the other end of the cable

**What:** Only routers one hop from a host router (a route with a single byte) become devices. Routers further down a daisy chain are left out.

**Why:** The protocol comes from the host's `usb4_portN/link`, which describes the first hop. The speed and lanes came from the fastest router anywhere in the chain. Behind a USB4 dock, a Thunderbolt 3 device could therefore show "USB4" with the dock's lanes. The card describes the cable's link, and the first hop is that link.

## 2026-12-01: The popup exits with status 2 when a restart can't help

**What:** The popup exits with status 2 when the compositor has no layer-shell support, or when a port has no side (neither firmware nor `--side` gives one). The Home Manager service sets `RestartPreventExitStatus=2`. A `--side` naming a port that doesn't exist yet still exits 1, and so does a port appearing after startup: both can resolve on restart.

**Why:** It is the same reasoning as "cablegram-powerd exits with status 2 when it can't run at all". Otherwise, on GNOME or with a missing `sides` entry, the service logs the same line every 5 s for the whole session.

## 2026-12-01: A source's PDOs are checked against USB-PD's order before use

**What:** After reading a source's PDOs, the helper checks them against the order every USB-PD source sends them in. The first is vSafe5V fixed; types go Fixed, Battery, Variable, then augmented; fixed voltages rise; battery and variable minimum voltages, and PPS maximum voltages, don't fall and don't repeat. A list that breaks a rule becomes a helper error, which the card shows as "No data". The check lives in `ucsi::SourcePdos::new`, the only way to build the list a contract and a report take, so the popup checks a report it reads as well. The rules are the kernel's own (`tcpm_caps_err`, drivers/usb/typec/tcpm/tcpm.c), which quote the spec. A response page also keeps at most the PDOs it asked for.

**Why:** debugfs gives the 16-byte response but not its length (the CCI data length, which the kernel's own `GET_PDOS` path uses). The helper therefore ends the list at the first trailing zero word. On firmware that leaves earlier bytes in its buffer past the length, such as a previous `GET_CONNECTOR_STATUS`, a leftover word could pass as an extra PDO and inflate "charger up to …". The ordering rules turn most such words into an error instead of a wrong number.

**Limit:** A leftover word that happens to fit the order (for example, a fixed supply above the last real one) still passes. The test laptop's firmware zero-fills, so this is unverified on hardware that doesn't. The exact fix needs the length, which debugfs doesn't expose.

**Rejected:** One PDO per `GET_PDOS` command. Without the length, a page past the end of the list can still hold an earlier word, so it has the same problem with five more commands.

## 2026-12-01: "Charging at 90 W" names the agreed contract

**What:** The card says "Charging at 90 W" for a 90 W USB-PD contract. The README describes it as the power the two sides agreed on.

**Why:** The user chose the wording. The figure is the contract (the source's voltage times the current the laptop requested), not a measured draw: with a full battery the laptop may take far less. No measured value is available from UCSI firmware without the PDO-details feature (docs/hardware-findings.md).

**Rejected:** "Charging up to 90 W" and "90 W contract": more exact, but the user preferred the plain wording.

## 2026-12-01: Only present ACPI children count toward a connector's number

Corrects "Find a port's UCSI connector by its position among the UCSI device's children", which cited the wrong kernel walker.

**What:** Before numbering the UCSI device's ACPI children, the helper drops those the kernel doesn't count as present: a child whose sysfs `status` (its `_STA`, in decimal) has neither the present bit (0) nor the functional bit (3). A child without `status` has no `_STA` and counts as present.

**Why:** For ACPI nodes, `device_for_each_child_node` walks `acpi_get_next_present_subnode` (the ACPI fwnode ops' `get_next_child_node`, drivers/acpi/property.c, v6.18), which skips children that `acpi_device_is_present` rejects (`present || functional`, drivers/acpi/scan.c). The earlier entry cited `acpi_get_next_subnode`, the inner walker, which doesn't skip them. With a disabled connector node among the children, the old count would have shifted every later connector and shown another port's wattage. Found by the blur worktree's review. The test laptop's connector nodes have no `_STA`, so its mapping is unchanged.

## 2026-12-01: Blur comes from GTK's CSS backdrop filter, after cablegram checks the compositor can blur

**What:** `--blur` (Home Manager: `services.cablegram.blur`, off by default) gives the cards `backdrop-filter: blur(10px)` and a lighter fill (0.8 instead of 0.86: the user asked for 0.8 or more, so a card stays readable over a busy background for anyone who just turns blur on). GTK 4.24 turns that filter into an `ext-background-effect-v1` blur region shaped like the card, rounded corners included, and the compositor blurs behind it. Before asking, cablegram checks the chain: GTK is 4.24 or newer, `GDK_WAYLAND_DISABLE` doesn't name the protocol, and the compositor offers `ext_background_effect_manager_v1` with the `blur` capability (asked on a second Wayland connection, since GTK doesn't expose the capabilities it receives). If a link is missing, it logs which one and draws plain cards. The pure rules are `backdrop::check_gtk` (checked first, with no connection) and `backdrop::check_compositor`; the probe is `view/blur_probe.rs`.

**Why:**
- `ext-background-effect-v1` is in wayland-protocols staging since May 2025. niri 26.04, Hyprland 0.56 (0.57.2 checked), KWin 6.7 and COSMIC implement it; Sway 1.11, river, labwc and Wayfire don't (wayland.app compositor table; Hyprland 0.56 release notes; niri 26.04 release notes).
- GTK 4.24 creates an `ext_background_effect_surface_v1` for every surface it makes (`gdk/wayland/gdksurface-wayland.c`, `get_background_effect` on surface creation). A second one for the same surface is the protocol error `background_effect_exists`, so cablegram can't bind the protocol on GTK's surfaces itself; CSS is the only way in.
- GTK only passes a blur to the compositor when the blur node's radius is at least 20 (`BACKGROUND_BLUR_THRESHOLD`, `gsk/gskblurutils.c`), and a CSS `blur(σ)` becomes a node of radius 2σ (`gtk/gtkcssfiltervalue.c`). Checked in nested niri: `blur(9px)` sends no region, `blur(10px)` sends a rounded one.
- GTK sends no sign when the compositor can't blur: no global, capabilities without `blur` (KWin drops it while its Blur effect is off), or the protocol disabled by `GDK_WAYLAND_DISABLE` (Omarchy issue #15793 suggests setting it globally on Hyprland, so that Hyprland's own blur rules apply instead). Without the check, `--blur` would quietly draw a lighter, harder-to-read card.
- The lighter fill only makes sense over a blur, so a plain card keeps the opaque one.
- CablePeek's cards are blurred too (`.ultraThinMaterial`, or `.glassEffect` on macOS 26; `Sources/App.swift`).

**Limits:** The check runs once at startup; turning the compositor's blur off later leaves the lighter fill over an unblurred background until cablegram restarts. The headless e2e test checks the protocol requests in nested niri, not the blurred pixels. The probe connects through `WAYLAND_DISPLAY`; a popup started with only `WAYLAND_SOCKET` (which GTK's connection consumes) logs that it can't reach the compositor and draws plain cards. The Home Manager service always has `WAYLAND_DISPLAY`.

**Rejected:**
- *Binding `ext-background-effect-v1` or KDE's `org_kde_kwin_blur` on GTK's `wl_surface` ourselves.* The first collides with GTK 4.24's own object; the second only helps KWin before 6.7, which has no `ext-background-effect-v1` (KWin 6.7 reportedly dropped `org_kde_kwin_blur` [unverified]).
- *Compositor rules keyed on the `cablegram` namespace* (Hyprland `layerrule`, SwayFX `layer_effects`, niri `layer-rule` with `background-effect`). They live in the compositor's config, which the Home Manager module doesn't own, and they blur the whole layer surface, including the gaps between stacked cards and outside the rounded corners (niri 26.04 release notes).
- *Exiting when blur is unavailable.* Blur is cosmetic; the cards still work without it.

## 2026-12-01: The card's headline is the link at the plug

Replaces the storage-first rule from CablePeek (the slowest drive headed the card).

**What:** The headline is the device at the plug: the USB4 router if the port has one, else the fastest USB device on a root-hub port (a stick, or a dock's hub), else the fastest USB device. Its line names it with its link facts. A drive behind it gets a line of its own, in orange, only when it holds a medium (a block device under it has a size above 0) and runs below 1 Gb/s; the slowest such drive is named. Power keeps its own line.

**Why:** The user asked for a more reasonable rule. Under storage first, a dock's empty SD card reader headed the card at 480 Mb/s in orange: a fixed part of the dock with no data on it, which limits nothing. The card answers "what did this plug get me": the link the cable and port negotiated, and anything slowing down what the user is actually using. A stick on its own is still the device at the plug, so its card doesn't change. The headline no longer depends on attributing devices deep inside a dock, the guess most prone to error (docs/port-mapping.md).

**Rejected:** Keeping storage first but skipping empty readers: a fast drive behind a slower dock would still head the card with a speed the plug doesn't have.

## 2026-12-01: A report stores the RDO and works the contract out on read

**What:** A contract report holds `{"rdo": …, "source_pdos": […]}`. `ucsi::PdContract` is built only from those two through `Contract::negotiated`, so reading a report works the contract out again and refuses one whose RDO doesn't select one of its PDOs.

**Why:** The report used to carry the contract's fields next to the PDOs with nothing tying them together; even test fixtures described a 20 V contract on a 5 V-only charger. Now the rule "the RDO selects a PDO" has one home, and every reader goes through it, as the PDO-order check already did. Both binaries ship together, so the format has no version (cablegram-report).

## 2026-12-01: The popup crate is laid out as model, input, view

**What:** `crates/cablegram/src` has `model/` (the observation types and the pure rules: `card`, `tracker`, `placement`, `backdrop`), `input/` (reads sysfs and the helper's reports into an observation; `Source`), `view/` (the GTK overlay and the blur probe, in the binary only) and `main.rs`, the controller that wires them: events in, the model decides, the view draws.

**Why:** The user asked for the code that drives the UI to be separate from the UI itself, and chose the MVC names. Data flows one way, input to model to view, and the folder names say which layer a file belongs to: `model/` is what the unit tests cover, `input/` what the fixture tests drive, and `view/` the only code that touches GTK or Wayland.

**Rejected:** `rules/` or `decide/` for the model: the user preferred the conventional MVC name, which also lets the observation types live with the rules over them.

## 2026-12-01: Cards show on every monitor by default

**What:** The popup keeps one pair of edge windows per chosen monitor (`gtk4-layer-shell`'s `set_monitor`) and shows every card on each. It follows the monitor list as it changes: a monitor plugged in gets its windows and the cards on screen, one unplugged loses them. `--monitor <connector>` (Home Manager: `services.cablegram.monitors`) limits the cards to the named monitors; with none named, all show them (`model::placement::Monitors`). A monitor is matched again when it learns its connector name: GDK lists a new monitor before its `wl_output` sends the name (`gdk_wayland_display_add_output`, gdk/wayland/gdkmonitor-wayland.c), so a named monitor plugged in later would otherwise never be picked up. A compositor whose `wl_output` is older than version 4 sends no names; then `--monitor` matches nothing, and the log lists the connected monitors with "(no name yet)".

**Why:** The user saw cards only on the laptop's screen after plugging in a monitor. With no monitor set, the compositor picks one when the surface maps, usually the focused output, so where a card appeared depended on focus. The user chose every monitor as the default: a card shows wherever they look, including on the monitor that was just plugged in.

**Rejected:**
- The built-in screen only: the card is about a socket on the laptop, but with the lid closed or the eyes on an external monitor, it goes unseen.
- The focused monitor: what happened before, without a guarantee.

## 2026-12-01: A blurred card's opacity is an option

**What:** `--blur-opacity` (Home Manager: `services.cablegram.blur.opacity`, 0 to 1, default 0.8) sets the fill of a blurred card. In Home Manager, `blur` became `{ enable; opacity; }`, so 0.1.0's `blur = true` is now `blur.enable = true`.

**Why:** The user asked for it. How much blur shows through is a matter of taste and of what is usually behind the cards. The default stays at the user's earlier choice of 0.8 or more, and lives only in `FillOpacity::DEFAULT`: the Home Manager option is unset by default and passes `--blur-opacity` only when set.

**Rejected:** Keeping `blur` a boolean with a separate `blurOpacity`: Home Manager options group a feature's settings under one attribute, and 0.1.0 is hours old. No compatibility shim, per the project's rules.

## 2026-12-01: Settings come from a TOML config file, with the command line winning setting by setting

Replaces how the Home Manager module passed its settings: as `--side`, `--monitor`, `--blur` and `--blur-opacity` flags in the unit's `ExecStart` ("Cards show on every monitor by default", "A blurred card's opacity is an option"). The blur and opacity settings are in the next entry.

**What:**
- The popup reads `$XDG_CONFIG_HOME/cablegram/config.toml` (`dirs::config_dir`: `XDG_CONFIG_HOME` if absolute, else `~/.config`), or the file named with `--config PATH`. Keys: `report-dir`, `monitors`, `[sides]` (port = `"left"` or `"right"`), `blur` and `opacity`. `--sysfs-root` stays command-line only (tests).
- Merge rule: a setting is a leaf of the file (`report-dir`, `monitors`, each port under `sides`, `blur`, `opacity`). A flag replaces the leaf it names; the rest come from the file, then the defaults. `--side port1=left` replaces port1's side and keeps the file's port0; `--monitor X` replaces the whole `monitors` list.
- Defaults live only in `settings::resolve` (`REPORT_DIR`, every monitor, no sides, no blur), except the opacity's, which depends on the backdrop (next entry). The flags have no clap defaults: with clap's derive API a default looks like a typed value and would hide the file (telling them apart takes `ArgMatches::value_source`, beside the derive, which `Option` fields make unnecessary); their help states the defaults in words, and a test checks the words against the constants.
- Errors stop the popup with exit status 2 (`EXIT_CANNOT_RUN`: a restart reads the same file): an unknown key (`deny_unknown_fields`), a bad value (the message is toml's, after the file's path: line, the line itself, and what is wrong), an unreadable file, and a `--config` file that doesn't exist. A missing default file means no settings.
- Parsing and merging are pure (`settings::parse_config` takes the read's result, `settings::resolve` takes argv and the file's `FileSettings`, and states each setting's precedence in one expression); `main.rs` only reads the file. Each value's rule keeps one home: `Side` and `FillOpacity` deserialize through their own `FromStr`/`TryFrom`.
- The Home Manager module writes the file as `xdg.configFile."cablegram/config.toml"` with `pkgs.formats.toml`, holding only the options that are set (cablegram's defaults cover the rest), runs `cablegram --config <xdg.configHome>/cablegram/config.toml`, and lists the generated file in `X-Restart-Triggers`.

**Why:**
- The user asked for a config file with the command line on top.
- TOML: what `serde` with the `toml` crate reads, with spans in its errors, and what `pkgs.formats.toml` writes. `toml` 1.2.3 was already in `Cargo.lock` through the GTK build scripts.
- Per-leaf replacement is one rule for every setting. Merging lists instead would leave the command line no way to narrow `monitors`; replacing all of `sides` because one port is named would drop the file's other ports, and with them start-up (a port without a side stops the popup).
- Home Manager: writing the file means a `cablegram` started by hand gets the service's settings, and the README documents one schema. `--config` is named because `xdg.configHome` reaches the service's environment only with `xdg.enable` (Home Manager `modules/misc/xdg`, `systemd.user.sessionVariables`), and a named file that is missing is an error rather than silently no settings. Without the restart trigger, a switch that only changes the file would leave the running service on the old settings; Home Manager documents `X-Restart-Triggers` for this (`modules/systemd.nix`), and its swayr module does the same.
- `nix/checks.nix` compares each generated file with the TOML it must hold (both parsed with `builtins.fromTOML` and rewritten by `pkgs.formats.toml`, then compared byte for byte), and one of them is `crates/cablegram/tests/home-manager-config.toml`, which the popup's tests parse: the module and the parser can't drift apart unnoticed.

**Limits:** A flag can't switch off what the file switches on: there is no `--no-blur`, and no flag for "every monitor" over a file's `monitors`. `--config` with another file is the way out.

**Rejected:**
- *Keep the flags in `ExecStart`.* Works, but a hand-started `cablegram` wouldn't see the settings, and there would be two ways for the module to say the same thing.
- *`--config` pointing at the store path, with no `xdg.configFile`.* Restarts for free, but a hand-started `cablegram` gets none of the settings.
- *A clap `default_value` on each flag.* With the derive API the file could then never apply: every run would carry the defaults as if typed. Reading `value_source` from `ArgMatches` would work, at the cost of a second parse path.
- *Hand-reading `XDG_CONFIG_HOME`.* `dirs` already does it as the spec says (relative paths ignored).

## 2026-12-01: One opacity setting for the cards' fill, blurred or not; blur is a plain switch

Replaces "A blurred card's opacity is an option" (`--blur-opacity`, `services.cablegram.blur = { enable; opacity; }`) and the plain card's fixed fill from "Blur comes from GTK's CSS backdrop filter…".

**What:**
- `--opacity` (file: `opacity`; Home Manager: `services.cablegram.opacity`, 0 to 1) sets the fill of every card, over a blur or not. It doesn't turn blur on.
- Unset, the fill is the default of the backdrop actually drawn: `FillOpacity::PLAIN` (0.86) over a plain backdrop, `FillOpacity::BLURRED` (0.8) over a blur. The rule is `Backdrop::fill` (model, unit-tested); `main.rs` applies it after the blur check, so `--blur` on a compositor that can't blur draws the plain default.
- Blur is a boolean: `--blur`, `blur = true` in the file, `services.cablegram.blur = true` in Home Manager (was `blur.enable`). The Home Manager assertion "opacity needs blur.enable" is gone: there is no illegal combination left.
- The Home Manager module leaves unset options (`sides`, `monitors`, `blur`, `opacity`) out of the config file.

**Why:** The user asked for one opacity option that applies with and without blur, and for unset options to stay out of the generated file. The two defaults stay: 0.86 is the plain card's design choice, readable over anything; 0.8 is the user's earlier choice of 0.8 or more over a blur ("Blur comes from GTK's CSS backdrop filter…"). Choosing by the backdrop actually drawn, not by the request, keeps the plain card as readable as before when blur isn't possible and no opacity is set.

**Rejected:**
- *One default for both (0.8 or 0.86).* 0.8 makes every plain card lighter than before; 0.86 makes a blurred card show less blur than the user chose.
- *Keeping `blur = { enable; }` in Home Manager.* With opacity gone from it, the group holds one boolean. No compatibility shim, per the project's rules.
## 2026-12-01: Every card is about one device and shows that device's own link

Replaces "The card's headline is the link at the plug", and the "built as facts then wording" part of "Cards show facts the headline doesn't, built as facts then wording" (the facts themselves stay).

**What:**
- **One rule for which devices get a card** (`card::port_card` and `card::device_cards`, pure, built on `device_at_port` and `gets_card`). It is the same for devices present at the plug and devices plugged in later.
  - **The device at the port always gets a card:** the USB4 router if the port has one, else the fastest device on a root-hub port. The card shows that device's own link, plus the port's power when this machine charges from it, so the port's power has one place. A USB 3 hub's USB 2 and USB 3 halves are both on root-hub ports; the faster half stands for the hub, and the other is a hub, which gets no card, so the hub shows as one card. With no data device, the port's card is about the power alone, as before.
  - **Other devices on the port** get a card when they hold a medium (a drive), or are held back to a slower link than they support (a SuperSpeed device below 1 Gb/s), when the hold is their own ("A held-back device gets a card only when the hold is its own", below). Each card shows the device's own link and never the port's power.
  - **No card:** input devices, audio, cameras, billboard, network adapters on their full link, hubs behind the plug, and empty card readers on their full link. A card reader behind a hub gets one each time a medium goes in, and loses it when the medium comes out. A USB 3 reader held to USB 2 keeps one, empty or not: it is held back.
- The plug's card no longer names a slow drive behind it, and no longer falls back to the fastest device anywhere on the port. A device behind a hub always comes with its root device (see the next entry), so that fallback had nothing left to cover.
- Cards are worded straight from the device (`device_card`, and `PowerState::render` for a power-only card); the `CardFacts` step is gone. The journal line of a device's card starts with its port and bus path ("port0 2-3.1: 480 Mb/s | …"), the port's card with the port alone.

**Why:**
- The user asked for several cards when a hub or dock has several devices behind one port, each card reporting its own device's speed rather than a summary.
- The user also asked that a monitor's built-in hub, audio, controls, webcam and billboard not become a pile of popups. Examples the user set, now unit tests in `model/card/tests.rs` and `model/tracker.rs`:
  - a USB-C monitor with a hub that charges: 1 card;
  - a dock with an SSD: 2 cards;
  - a stick plugged into the monitor's hub later: 1 card;
  - a keyboard plugged into the hub: none.
- `CardFacts` was built and worded on the spot at every call; the user approved removing it.

**Rejected:**
- *A card for every device behind the hub.* A monitor or dock brings several fixed devices, so every plug would show a stack of cards nobody acts on.
- *One card per port listing its devices.* That is a summary, not each device's own link.
- *Saying "display" on a monitor's card from the Type-C partner's DisplayPort alt mode (SVID ff01, `active`).* UCSI registers a partner's alt modes only when the firmware sets `UCSI_CAP_ALT_MODE_DETAILS` (`ucsi_register_altmodes`, drivers/usb/typec/ucsi/ucsi.c, v6.18). The test laptop's firmware reports `features = 0x0000` (docs/hardware-findings.md), so the fact can't be read there.

**Limits:**
- **A hub that runs at USB 2 only** made every USB 3 part behind it a card. See "A held-back device gets a card only when the hold is its own", below.
- **A card reader plugged straight into the port** showed nothing for a medium inserted after the 8 s window. See "What is plugged in is tracked from startup, apart from the cards", below.

## 2026-12-01: A device behind a hub belongs where its root device belongs

Refines "A device belongs to the latest plug whose window covers its appearance" and "Use the kernel's port links when present, and skip built-in ports". Those rules now apply only to the devices they can't be avoided for.

**What:**
- Each device records where it hangs (`observation::Attachment`).
  - On a root-hub port, or a USB4 router one cable away: it belongs to the Type-C port the kernel links it to, else to the latest plug whose window covers its appearance (plug timing).
  - Behind a hub, at any depth: it belongs wherever its root device (the device on the root-hub port above it) belongs, whenever it appeared.
- So a device plugged into a dock or monitor long after the dock itself still finds its port, and gets a card if `gets_card` says so.
- **Still matched by timing**, when the firmware gives no `connector` link (the test laptop): the devices on root-hub ports, including a dock's hub halves and the USB devices tunnelled through USB4, and USB4 routers.

**Why:**
- The user asked for cards for devices hot-plugged into a hub that is already plugged in. Plug timing can't place them: the plug's window is long over.
- The USB tree is exact: a device behind a hub came through the same socket as the hub (docs/usb-topology.md). Evidence: the inventory test `a_device_behind_a_hub_follows_the_hub_not_the_latest_plug`, where timing alone would pick the port plugged later; the fixture tests in `tests/source.rs`; and e2e step 7, where a stick plugged into a hub after its 8 s window gets a card.

**Limits:**
- A root device that re-enumerates after its plug's window (a dock's hub resetting) is matched by timing again and fails, so nothing behind it gets a card.
- A root device matched to the wrong port by timing (a USB-A hub plugged in within 8 s of a USB-C plug: USB-A sockets report `hotplug` too) takes everything later plugged into it to that port, for as long as the plug lasts. Before, only devices appearing within the window were affected.
- A root device that can't be read (no known `speed`) is left out together with everything behind it, since nothing behind it can be placed without it.
- Ports in use when the popup started got no cards, even for devices plugged into their hub later. See "What is plugged in is tracked from startup, apart from the cards", below.

## 2026-12-01: Each card has its own timer; a port's cards go with the port; the others glide into place

**What:**
- **Timers.**
  - The port's card keeps the plug's timing: it follows new data for 8 s after the plug and stays 4 s after its last change.
  - A device's card appears when the device qualifies and stays 4 s, on its own timer.
- **Removal.**
  - A device taken out of the hub, or no longer picked (a medium taken out), loses its card at once.
  - Unplugging the port hides every card of the port still showing. The tracker keeps the relation (`Tracker::cards`, per port); the screen doesn't.
- **On screen.**
  - The cards on an edge are one flat column in `CardId` order: by port, the port's card first, then its devices' cards, with the same 8 px gap everywhere.
  - Each card sits in a slot whose height includes the gap above it. The slot opens as the card slides in and closes after the card has faded, both over the 300 ms slide-in time. The cards above a removed card glide down by its height instead of jumping.
  - The column sits in the bottom corner of its window at the screen edge, at its own size, and a card whose slot has closed asks for no width (its revealer goes back to the slide, whose rest state has no width; the fade's crossfade keeps the full width, gtk/gtkrevealer.c `get_child_size_scale`).

**Why:**
- **Own timers.** Devices arrive independently, a hot-plugged one long after the rest. A shared timer would either bring back faded cards when a device arrives, or cut a new card short.
- **Removal with the port.** A card for something no longer plugged in is wrong.
- **Packing into the corner.** Unpacked, a card above a removed one floated where it was until every card on its edge had gone. The new e2e reflow check found this in headless sway: the window kept its height while mapped, so a closed slot left a gap below the remaining card. The previous view behaved the same, since a faded card only became invisible. For the same reason the window kept its width: a narrow card shown after a wide one had gone was stretched to the old width (e2e step 6 found 229 columns against 182 alone). Each half of the fix was shown to be needed: without either, the check fails.

**Evidence:** Tracker unit tests for each timer and both removals; e2e step 5 (screenshots taken back to back catch the card above a removed one partway down; a build whose slot closes at once fails it); e2e step 7.

**Limits:**
- A card's widget stays in the column, its slot closed, after the card has gone, and the same `CardId` reuses it. The number of widgets grows with the ports and bus paths that have had a card, not with time.
- A card's slot keeps it unmapped while closed, and a GTK revealer that isn't mapped jumps to its end (`gtk_revealer_start_animation`, gtk/gtkrevealer.c). So the card starts sliding in once its opening slot maps it, a frame after the slot starts opening. e2e step 3 checks that the card comes in sideways.

**Rejected:** *A group widget per port.* It isn't needed once the slots close smoothly, and the relation lives in the model.

## 2026-12-01: What is plugged in is tracked from startup, apart from the cards

Replaces the startup rule of "A device behind a hub belongs where its root device belongs" (ports in use at startup got no cards, ever) and the "card reader plugged straight into the port" limit of "Every card is about one device and shows that device's own link".

**What:**
- **The model.** `model::inventory::Inventory` keeps, reading by reading, every plugged port (`Plug::AtStartup` or `Plug::At { at, unplugged_at }`), every device with when it was first read, which port each device belongs to (`devices_by_port`), and each port's power (`power`). It includes what was there when cablegram started. `Inventory::update(reading, now) -> Vec<Change>` reports what a reading changed: `Unplugged(port)` and `MediumIn(device)`; the tracker matches a medium to the port the device is on.
- **The card rule.** `tracker::Tracker` turns the inventory and its changes into cards, with `card::port_card` and `card::device_cards` (pure) deciding what a port shows.
  - What is there at startup is remembered as already seen: its cards start hidden, so only what changes afterwards shows. That includes a device plugged into a dock that was there at startup and placed through the kernel link (see "A device present at startup is placed only through evidence"), and a medium put into a reader.
  - A medium going into a device shows the card about it again: the port's card for the device at the port, after its 8 s window too, and the device's own card otherwise (such as a USB 3 reader held to USB 2, which keeps a card when empty), even when the card's text is unchanged.
- **Placing devices.** A device behind a hub follows its root device, as before. A root device belongs to:
  - the Type-C port its `connector` link names;
  - else, if it appeared after startup, the latest plug whose window covers its appearance (plug timing);
  - else, if it was there at startup, nowhere: see "A device present at startup is placed only through evidence", below.

**Why:** The user asked for a watcher of all devices and events, independent of the cards, so that what was present at startup is tracked and later events on it get cards: a dock plugged in before login, a card going into a reader.

**Still a guess, and why:**
- **Root devices without a kernel link** (the test laptop's firmware gives none, docs/port-mapping.md) are placed by plug timing when they appear after startup; present at startup, they are not placed (below). Nothing in sysfs ties a USB root port to a Type-C port without the link. The kernel reads only `_UPC`'s "connectable" element and `_PLD`'s user-visible bit, not the connector type, so even a USB-A root port can't be told from a USB-C one (`usb_acpi_get_connect_type`, drivers/usb/core/usb-acpi.c, v6.18).
- **A root device that re-enumerates later** (a dock's hub resetting) is matched by timing, which fails outside a plug's window.

**Evidence:** Inventory tests (placement at startup, the changes `update` reports, power freshness) and tracker tests: a dock present at startup and linked to its port by the kernel shows a stick plugged into it later and nothing for itself or what it held; unplugging one of two startup ports shows nothing; a reader at the port, plugged later or present at startup, shows the port's card on each medium, within its window after the card faded too; a held-back reader behind a hub shows its own card again on a medium (`a_medium_shows_a_held_back_readers_card_again_after_it_faded`). e2e step 8 checks the startup dock with the real binary. Each of these failed on a build with its rule removed (startup cards not seeded, no re-show on a medium); the review found the in-window case on earlier code.

**Rejected:**
- *Learning which root port belongs to which Type-C port and storing it per machine.* It was rejected before ("Use the kernel's port links…"), and it adds state that a firmware update can make wrong.
- *Placing every device present at startup on a plugged port by its USB 3 controller* (on Intel, the Thunderbolt controller's xHCI serves only Type-C ports). It is specific to one vendor's layout [unverified for others].

## 2026-12-01: A held-back device gets a card only when the hold is its own

Refines "Every card is about one device and shows that device's own link": it replaces the held-back rule there, and the "hub that runs at USB 2 only" limit.

**What:** A device on the port, other than the device at the port, gets a card when it holds a medium (unchanged). It also gets one when it is held back to a slower link than it supports (`SlowLink::HeldBack`) **and** both of these hold:
- **The user plugged it in.** Its hub doesn't mark its port built in: sysfs `removable` isn't "fixed" (`Attachment::BehindHub { built_in }`).
- **The port reaches SuperSpeed elsewhere.** Some USB device on the port runs at 1 Gb/s or more.

So a built-in part of a dock, or anything behind a port that is USB 2 as a whole, gets no held-back card. The hub or the port holds it back, and the port's card already shows that with its headline (480 Mb/s, and "USB 3 hub on a USB 2.0 link" when the hub's BOS lists SuperSpeed). The rule is `card::gets_card`. Examples, as unit tests:
- A USB-2-only monitor hub with a built-in USB 3 webcam, audio and controls: 1 card.
- A dock with its 2.5 GbE adapter on USB 3: no card for the adapter. The same adapter plugged in and held to USB 2: a card. Built in and wired to USB 2: no card.
- A stick in a monitor's USB 2 hub: a card. An SSD in a USB 3 dock: a card.

**Why:** The user saw that a monitor whose hub runs at USB 2 only (to give DisplayPort all four lanes) made every USB 3 part behind it a card. The bottleneck there is the port, not each device. A held-back card is worth showing when the user can fix it: another socket or another cable.

**Evidence:**
- **Kernel.** `removable` is "fixed" when the firmware marks the port hard-wired or not used. Otherwise it is "fixed" when a compound hub's `DeviceRemovable` bit says so, and "unknown" for a non-compound hub (`set_usb_port_removable`, drivers/usb/core/hub.c, v6.18).
- **The test machine's dock** (read-only sysfs, a Microchip USB7206 smart hub behind an Intel USB 3 hub on port1) marks its inner hubs and its Realtek 2.5 GbE adapter `removable=fixed`. The adapter runs at 5 Gb/s, so it isn't held back.
- **Unverified:** whether monitors' hubs set these bits for their built-in webcams and audio [unverified]. Without them a built-in part reads "unknown" and counts as plugged in. On a USB-2-only port it still gets no card.

**Rejected:**
- *Deciding by interface class* (video 0e, communications 02/0a, vendor ff, or the bound driver, such as r8152 for Realtek network adapters). A class says what a device is, not whether its link holds the user back. A webcam is fine at USB 2 for many resolutions, and vendor-specific network adapters share class ff with everything else. This would be a second rule next to the held-back one.
- *`bMaxPower`, `quirks`, `maxchild`, `rx_lanes`/`tx_lanes`.* None says whether a device is built in or held back by its own socket. The lanes describe the link already in `speed`.
- *A count on the port's card ("2 USB 3 devices at USB 2.0").* The headline already shows the port's speed. It is left as an option if the user wants the count.

## 2026-12-01: A device present at startup is placed only through evidence

Replaces the startup placement in "What is plugged in is tracked from startup, apart from the cards" (elimination: devices present at startup belonged to the one USB-C port in use then, if exactly one was).

**What:** A root device present when cablegram starts belongs to a port only when the kernel's `connector` link names that port, and a device behind a hub only when its root device does. Otherwise it is unplaced, and so is everything behind it, now and later: no cards for them, and none for what is plugged into them afterwards. `Plug::AtStartup` carries nothing more (`model/inventory.rs`, `owner`).

**Why:** The user's rule: "do not guess without any evidence". Elimination was a guess. sysfs can't tell a USB-A root port from a USB-C one (`usb_acpi_get_connect_type` reads neither `_UPC`'s connector type nor anything else that would), so anything in a USB-A socket at startup, even with only a charger on the USB-C port, would have been counted as that port's.

**Evidence:** Inventory tests: without a link, devices present at startup aren't placed, and neither is a stick plugged into them later; with a link they are. Tracker tests: an unlinked dock present at startup shows nothing later; a linked one shows a stick plugged into it later. e2e step 8 gives the fixture's hub a `connector` link and checks the stick's card; with the link removed, the step fails.

**Rejected:** *Elimination at startup* (the replaced rule): a guess without evidence, wrong for USB-A devices, as above.

**Limit:** On machines whose firmware gives no `connector` link, such as the test laptop, a dock or monitor already plugged in when cablegram starts gets no cards for devices plugged into it later. Replugging it gives cards again, through plug timing.

## 2026-12-01: The popup's view is iced on iced_exwlshell

Replaces the GTK view, and with it: the mechanism in "Blur comes from GTK's CSS backdrop filter, after cablegram checks the compositor can blur" (and its GTK 4.24 requirement), the GTK monitor handling in "Cards show on every monitor by default", and the 350 ms fade-out with the GTK-specific "On screen" and "Limits" points of "Each card has its own timer; a port's cards go with the port; the others glide into place". What those entries decide about behaviour (blur only when the compositor can, every monitor by default, slots that close smoothly) stands.

**What:**
- **Toolkit.** iced 0.14 on iced_exwlshell (pinned `=0.21.4`), as a daemon with no surface until a card needs one. On each chosen monitor, one layer-shell surface per screen edge that has cards: full height, at the screen edge, on the overlay layer, no keyboard focus, an empty input region (clicks go through). The 14 px margin is padding inside the surface, so a card slides fully off-screen (`view/mod.rs`). Monitors are matched by connector name once the compositor sends it (`OutputUpdated`).
- **Model.** Stacking, slide-in, slide-out and close-up are pure code in `model/stack.rs`, unit-tested. The view draws what it returns, and opens a surface on each monitor `Monitors::includes` takes, for each side with cards. A card hidden before its edge drew it never shows; one shown again while sliding out slides back from where it is. A card whose slot is still opening is cut off at the slot's bottom, drawn and blurred alike, so it never covers the card below.
- **Exit.** A card leaves by sliding back out past its screen edge (the slide-in reversed, 300 ms), then its slot closes over 150 ms (Material 3 `duration.short3`, its "small utility" duration). The last card on an edge skips the close-up. This replaces the fade-out.
- **Blur.** With `--blur`, each card reports its rounded rectangle, shifted with its slide and cut to its slot like the card itself, as an `ext-background-effect-v1` blur region (`view/slide.rs`; iced_exwlshell sends the regions when they change). `view/probe.rs` asks the compositor, as before, and `main.rs` draws plain cards, logging the reason, when it can't blur; the GTK version and `GDK_WAYLAND_DISABLE` checks are gone with GTK.
- **Surface-format fix.** iced comes from a fork (github.com/yuxqiu/iced, branch `0.14-no-rgb10a2`, rev `77e7f24`: the 0.14.0 tag plus iced master `ed36c6e1`, which blacklists 2-bit-alpha surface formats), through `[patch.crates-io]` git entries for `iced_wgpu`, `iced_graphics`, `iced_core`, `iced_futures` and `iced_debug`. It stays until an iced release with the fix, and an iced_exwlshell release on it, exist.
- **No CPU fallback.** iced is built without default features (`wgpu`, `wayland`, `crisp`, `web-colors`, `advanced`, `tokio`; no `tiny-skia`, no `x11`).
- **Startup checks.** cablegram exits with status 2, saying what to install, when wgpu finds no adapter or fontconfig matches no font for `sans-serif` (`view/startup.rs`). The adapter check makes iced_wgpu's request without a surface to check against, so it logs the adapter that will draw unless that one can't present to the surface.
- **Low-power GPU.** cablegram sets `WGPU_POWER_PREF=low` unless it is set: iced_wgpu asks for the high-performance adapter, and iced_exwlshell keeps the GPU device open between cards (`keep_compositor_alive`), which on a laptop with a discrete GPU could keep that GPU from powering down [unverified: tested only on a single-GPU machine]. The cards take no input, so the clipboard worker is off (`iced_exwlshell::disable_clipboard`).
- **Font.** The face fontconfig picks for `sans-serif` (`FcFontMatch` through the `fontconfig` crate, as `fc-match sans-serif`), loaded into iced's font system. No font option. A line's width is `LINE_CHARS` times the font's average letter-and-digit width, measured with iced's text stack.
- **Distribution.** NixOS: the Nix package (rpath to the Wayland, Vulkan and EGL loaders; the driver from `hardware.graphics`). Home Manager on other distributions: the Nix package with `targets.genericLinux.gpu`. Everyone else: release tarballs built on ubuntu-22.04 and ubuntu-22.04-arm (glibc 2.35).

**Why:**
- **Size and dependencies.** The user wanted GTK gone: the GTK package's Nix closure was 1005 MB in 286 paths (gtk4's GStreamer media backend), and users outside Nix needed GTK 4.12+ and gtk4-layer-shell (4.24 for blur), which Ubuntu packages only from 24.10. The iced package's closure is 100 MB in 32 paths (`nix path-info -rS`), most of it libxkbcommon and systemd's libudev.
- **Less hand-drawing.** The user preferred iced to raw smithay-client-toolkit, which would mean drawing layout, text and animation by hand.
- **The format fix is needed on real hardware.** On Mesa with dmabuf, crates.io iced_wgpu 0.14.0 picks `Rgb10a2Unorm` and the cards lose their translucency. `scripts/gpu-translucency-check.sh` on an Intel GPU: unpatched, Vulkan picks `Rgb10a2Unorm` and a card at opacity 0.5 over #2d3a4a reads (29, 33, 40) instead of (36, 43, 52); with the fork, Vulkan picks `Bgra8Unorm` and OpenGL `Rgba8Unorm`, and both match exactly on two backgrounds.
- **No silent black strip.** Without a GPU driver, iced's `tiny-skia` fallback presents through softbuffer's alpha-less `Xrgb8888` buffer: an opaque black strip down the screen edge. Without the fallback, the failure is an error at startup, not at the first plug.
- **Slide-out, not fade.** `ext-background-effect-v1` has no blur strength, so a region can't fade with its card. Keeping the region under a fading card left a blurred ghost rectangle (nested niri); dropping it, as GTK did, made the card pop from blurred to see-through as it started to leave. Sliding out keeps card and blur together (user's choice, after frames of a middle card and of a whole plug's group leaving, with and without blur).
- **Font from fontconfig.** cosmic-text, iced's text stack, maps `sans-serif` to "Open Sans" (cosmic-text 0.15 `FontSystem::new_with_fonts`) and falls back to any face, even a serif one; the desktop's choice is fontconfig's.
- **The Nix package can't use a distribution's driver by itself.** Nix's dynamic loader ignores `/etc/ld.so.cache` and `/usr/lib`, so in an Ubuntu 22.04 userland the Nix build found no adapter; a glibc 2.35 build drew correctly there.

**Evidence:** `scripts/headless-e2e.sh` passes all its checks with the iced view (51, including the new ones: no GPU driver, no font and a report directory that can't be watched exit with status 2, the font follows fontconfig's rules, and a leaving card is caught cut off by the screen edge). `model/stack.rs` tests, and the e2e's slide-out and reflow checks, each fail on a build with the slide-out or the close-up removed. `scripts/gpu-translucency-check.sh` fails on the unpatched iced_wgpu (above).

**Rejected:**
- *Staying on GTK:* the user's reason for asking.
- *SCTK with tiny-skia and cosmic-text:* too much drawn by hand (user).
- *Slint:* layer-shell only through AGPL/GPL crates. *egui:* no maintained layer-shell integration.
- *For the format fix:* a vendored copy of `iced_wgpu` (432 KB of copied code next to a fork the user already keeps); a Nix-only patch (release and `cargo` builds stay broken); forcing `WGPU_BACKEND=gl` (environment-based, and wgpu's best-effort backend).
- *Fading out:* keeping the blur leaves a ghost; dropping it pops (above).
- *For the font:* parsing fontconfig's files ourselves, bundling a font, or a font option (user).
- *Shipping only the Nix package for non-NixOS users:* it finds no system driver without Home Manager's GPU module or nixGL.
