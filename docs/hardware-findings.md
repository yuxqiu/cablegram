# What the test laptop exposes

Checked 2026-11-30 on a laptop with two USB-C ports and the UCSI Type-C driver by reading sysfs through the usbeehive 0.12.1 library and by hand. Setup at the time: a USB4 monitor with a built-in hub and Ethernet, which also charges the laptop, on `port1`; nothing on `port0`.

## Per CablePeek field

| CablePeek field | Available here | Source / reason |
|---|---|---|
| Plug / unplug events | Yes | udev via `usbeehive::watch` |
| Port position on screen edge | Partly | `physical_location`: both ports read `horizontal=left vertical=upper panel=unknown`. Enough to put a popup on the left edge; it can't tell the two ports apart. |
| USB link speed per device, hub tree | Yes | `/sys/bus/usb/devices/*/speed` |
| Thunderbolt / USB4 link speed | Yes | `/sys/bus/thunderbolt/devices/0-1/{rx,tx}_{speed,lanes}`: 20 Gb/s × 2 lanes each way, plus vendor and device name |
| Charging power (W) | Not through sysfs; yes through root debugfs | sysfs: `current_now` 4.5 A, `voltage_now` 0. Debugfs `GET_PDOS` gives the profiles, so 20 V × 4.5 A = 90 W (see below) |
| Charger power profiles | Not through sysfs; yes through root debugfs | `pd2` has no `source-capabilities`; debugfs `GET_PDOS` returns them |
| Cable e-marker (W, speed) | No | No `port1-cable` in sysfs. Debugfs `GET_CABLE_PROPERTY` answers, but with values that can't be right (see below) |
| Partner PD identity | No | `port1-partner` has no `identity` |
| Which port a USB/USB4 device is on | No | No `usbN-portM/connector` or `usb4_portN/connector` links: the kernel creates them only when the firmware's data matches, and on this laptop it doesn't (docs/port-mapping.md) |
| SD bus mode | Not checked | |

## Why charging watts read 0 V

Checked against the kernel source at tag v6.18.65 (`drivers/usb/typec/ucsi/psy.c` and `ucsi.c`):

- `current_now` is the operating current from the RDO, the request the laptop sent to the charger (`ucsi_psy_get_current_now`). The 4.5 A is that request, not a measurement.
- `voltage_now` looks up the voltage of the requested profile in `con->src_pdos[]`, the charger's profile list (`ucsi_psy_get_voltage_now`). `voltage_max` and `current_max` read the same list. All three are 0, so the list is empty.
- The list is filled by `ucsi_get_pdos()`, which returns nothing unless the firmware's UCSI capabilities include `UCSI_CAP_PDO_DETAILS` (`ucsi.c:845`).

### Firmware answers (via root debugfs, `/sys/kernel/debug/usb/ucsi/*/`)

`GET_CAPABILITY` (`0x6`) returned `0x01200300013000000000000200000100`. The file prints the high 64 bits first, and `struct ucsi_capability` is packed little-endian:

| Field | Value | Meaning |
|---|---|---|
| attributes | `0x00000100` | AC supply only |
| num_connectors | 2 | |
| features | `0x0000` | No optional features: no PDO details, cable details, PD messages or alt-mode details |
| bc / pd / typec version | `0x0130` / `0x0300` / `0x0120` | BC 1.3, PD 3.0, Type-C 1.2 |

`GET_PDOS` for connector 2 (`port1`), partner, source, PDOs 1–4 (`0x700820010`) answered anyway:

| PDO | Raw | Decoded (fixed supply: bits 19–10 × 50 mV, bits 9–0 × 10 mA) |
|---|---|---|
| 1 | `0x2f81912c` | 5 V, 3 A |
| 2 | `0x0002d12c` | 9 V, 3 A |
| 3 | `0x0004b12c` | 15 V, 3 A |
| 4 | `0x000641c2` | 20 V, 4.5 A (90 W) |

The 4.5 A request can only be for PDO 4 (all the others top out at 3 A), so the laptop charges at a 20 V × 4.5 A = 90 W contract. `GET_CONNECTOR_STATUS` (`0x20012`) confirms it: the RDO is `0x438709c2`, which is object position 4 at 4.5 A. PDOs 5–7 (`0x604820010`) came back empty, so the monitor offers exactly four.

The firmware hides the feature but answers the command, so the data can be reached without the flag: either through a kernel change that skips the flag check for this laptop, or through a root helper that sends the command over debugfs.

### Cable property

`GET_CABLE_PROPERTY` for connector 2 (`0x20011`) returned `0x00000000000000000000000001143200`. Decoded with the kernel's `struct ucsi_cable_property` (`ucsi.h`):

| Field | Raw | Decoded | Why it's wrong |
|---|---|---|---|
| speed_supported | `0x3200` | exponent 0 (b/s), mantissa 3200: 3,200 b/s | The link runs USB4 at 20 Gb/s × 2 lanes |
| current_capability | `0x14` | 20 × 50 mA = 1 A | The laptop draws 4.5 A through it |
| flags | `0x01` | VBUS in cable, passive, plug type A | The link is USB-C on both ends |

So cable data stays off the card.

## Consequences for a popup

- A layer-shell popup on the left edge, shown on plug, with the USB4 link speed, the monitor's name and the USB device speeds, can be built from data that is present.
- Charger wattage and profiles are available only by going around the firmware's missing feature flag, through a kernel change or a root helper. Cable limits can't be shown: the firmware's cable answer contradicts what's happening on the cable.
- With both ports in use, sysfs can't say which devices are behind which port. Both ports read the same location, so where the popup goes isn't affected, but what goes in it is.

## Kernel lockdown

With kernel lockdown on, debugfs refuses files that have any mode bit beyond read (`fs/debugfs/file.c`, `debugfs_locked_down`). The UCSI `command` file is mode 0200, so `cablegram-powerd` can't work under lockdown. It reads the active mode from `/sys/kernel/security/lockdown` and exits with status 2 before writing any report; only when that file is missing does each port's report carry the open error instead. The test laptop runs without lockdown.

## First real-plug run (2026-12-01)

`cable-powerd` and `cable-popup`, the names before the rename to cablegram, ran on the test laptop while the USB4 monitor was plugged into `port1` twice:

| Plug | Cards shown | What happened |
|---|---|---|
| 1st: the monitor misbehaved (its own fault) | Detecting … → 4.5 W · Powering the device → 90 W · USB-PD charger | The monitor first drew power from the laptop, then charged it, but no USB4 data link came up, so the card correctly showed power only. The helper logged one connector mismatch while the roles swapped; the next refresh cleared it. |
| 2nd: working | Detecting … → 40 Gb/s · USB4 · (monitor name) · charging at 90 W, in the card wording at the time | Correct. |

## Plug timing of the USB4 monitor (2026-12-01)

A plug of the USB4 monitor into `port1`, its hub coming up at USB 2 only, as the popup's journal logged it (`journalctl --user -u cablegram -o short-precise`), from the "Detecting …" line:

| Time | Card | Gap |
|---|---|---|
| 0 | Detecting … | |
| +0.41 s | 4.5 W · Powering the device (this laptop the source, USB-PD at 5 V) | 0.41 s |
| +1.89 s | 480 Mb/s · USB2.1 Hub · USB 3 hub on a USB 2.0 link | 1.48 s |
| +2.60 s | the same, charging at 90 W (this laptop the sink) | 0.71 s |

The kernel logged the hub's enumeration at +1.35 s to +1.75 s. The power roles swapped 2.2 s after the first contract: the laptop took the source role first, agreed a 5 V contract, and a power-role swap then made the monitor the source. Linux shows nothing of a swap before it completes (`UCSI_CONSTAT_POWER_DIR_CHANGE`, `ucsi_handle_connector_change`, drivers/usb/typec/ucsi/ucsi.c, v6.18). The kernel gave the monitor's USB-PD object (`/sys/class/usb_power_delivery/pd2`) no capabilities on this laptop. The longest gap, 1.48 s, is what `tracker::QUIET` (2 s) is chosen to exceed.

## What sysfs says about a USB device's version

Checked against Linux v6.18.65 (`drivers/usb/core/sysfs.c`, `drivers/usb/core/hub.c`, `Documentation/ABI/`):

| Attribute | Meaning | Values |
|---|---|---|
| `speed` | The negotiated link speed in Mb/s, set from the hub port's status on reset (`hub.c`). The ABI doc calls it the "max speed", but the code shows the current link. | `1.5` Low, `12` Full (also printed for an unknown speed), `480` High, `5000` SuperSpeed, `10000` SuperSpeed+, `20000` Gen 2x2 |
| `rx_lanes`, `tx_lanes` | Lanes in use | 1, or 2 for dual-lane USB 3.2 |
| `version` | `bcdUSB` from the device descriptor of the mode the device runs in: a USB 3 device running at USB 2.0 reports ` 2.10` (USB 3.2 §9.6.1) | e.g. ` 2.10`, ` 3.20` |
| `bos_descriptors` | The Binary Object Store: a SuperSpeed or SuperSpeedPlus capability in it lists what the device can do, whatever link it trained | binary |

So the speed tells you the USB version a link runs at, and the BOS tells you what the device could do; `version` can't, because it follows the mode the device runs in. 10000 Mb/s is either Gen 2x1 or Gen 1x2; the lane count separates them. usbeehive's `LinkSpeed::label` calls 20 Gb/s "USB4", which is wrong for a plain USB device, so cablegram doesn't use it.
