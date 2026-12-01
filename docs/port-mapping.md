# Linking a USB-C port to the devices behind it

Researched 2026-12-01: Linux v6.18 / v6.18.65 source, the source of ChromeOS typecd, usbeehive, the three whatcable ports, cyme, bolt, fwupd and CablePeek, and sysfs on the test laptop.

**Summary:** Linux has exactly one exact link between a Type-C port and its USB and USB4 ports. Firmware must provide it, and the test laptop's firmware doesn't, so cablegram must infer the link. No existing Linux tool does better than "use the kernel link if present". Two cheap rules would make cablegram's guess exact in the common cases.

## The kernel link

`typec_link_ports()` (`drivers/usb/typec/port-mapper.c`) is the only code that links a Type-C port to USB ports and USB4 ports:

- It compares a CRC of the whole ACPI `_PLD` buffer of the Type-C connector node (`\_SB.UBTC.CRxx`) with every other ACPI device: `if (con_adev->pld_crc == adev->pld_crc)` (port-mapper.c:56-64; the CRC is computed in `acpi/scan.c:731`). Every `_PLD` field must be byte-identical.
- It binds through the component framework, which is all-or-nothing. If one matched ACPI node has no live device, nothing is linked (`component.c:192-195`).
- On success it creates:
  - `usbX-portY/connector` and the reverse link under the Type-C port (`usb/core/port.c:700-704`)
  - `portN-partner/<bus-port>` and `<usbdev>/typec` when a device enumerates (`typec/class.c`, `typec_partner_link_device`)
  - `usb4_portN/connector`, if the USB 3 port's `_DSD` also has `usb4-host-interface` and `usb4-port-number` (`thunderbolt/usb4_port.c`)

UCSI adds nothing of its own. It gives connector N the N-th child firmware node of the UCSI device (`ucsi_find_fwnode`).

## The test laptop

The firmware provides none of the links above. Its ACPI tables suggest why: the USB4 port numbers it gives the Thunderbolt-side USB 3 ports don't match how the kernel numbers USB4 ports, so the USB4 match is never found, and the all-or-nothing rule then drops the USB links as well. This is the likely cause, not a confirmed one; two of the inputs are runtime values. The details are machine-specific and kept out of the repository.

## Other tools

| Tool | Port ↔ device mapping |
|---|---|
| ChromeOS typecd | Only the kernel link (`portN-partner/<bus-port>`); for Thunderbolt, it counts devices before and after mode entry. |
| usbeehive | Only the kernel link. It has no USB4 mapping: it marks every connected port as USB4 when any USB4 link exists. |
| whatcable (3 ports), cyme | No mapping. |
| bolt, fwupd | No mapping. |
| CablePeek (macOS) | Firmware properties in the IORegistry (`usb-c-port-number`, `UsbIOPort`, Thunderbolt `Socket ID`): the macOS equivalent of a working `_PLD` match. |

No tool uses plug timing or matches the partner's PD identity against the USB `idVendor`.

## Options for cablegram, most reliable first

cablegram implements 1, 3 and 5, and matches only the devices on root-hub ports (and USB4 routers) this way. A device behind a hub belongs wherever the device on the root-hub port above it belongs, whenever it appears: the USB tree says so, which is how a stick plugged into a dock long after the dock still finds its port. Rules 2, 4 and 6 are not implemented; rule 2 can't be checked, since sysfs doesn't say which root ports are Type-C-capable (DECISIONS, "A device present at startup is placed only through evidence").

1. **Use the kernel link when it exists.** A device whose root-hub port has a `connector` link belongs to that Type-C port, and so does everything behind it. A USB4 router belongs to the Type-C port its host adapter's `usb4_portN/connector` link names. (`portN-partner/<bus-port>` comes from the same match and adds nothing.) On firmware whose `_PLD` data matches, this removes the guess.
2. **Elimination.** When only one Type-C port is plugged in, every new device on a Type-C-capable root port belongs to it. This would be exact whenever it applies, but sysfs can't tell a Type-C-capable root port from a USB-A one (`usb_acpi_get_connect_type`, drivers/usb/core/usb-acpi.c), so a device in a USB-A socket can't be excluded.
3. **Leave out devices that can't be behind a USB-C port.** Skip root ports with `connect_type` "hardwired" or "not used". If the firmware gives a USB port a `connector` link to a different Type-C port, skip that too. This stops a USB-A stick plugged at the same moment from landing on a USB-C card, on machines where the USB-A ports are on a separate controller.
4. **Remember root ports per Type-C port.** Each time rule 2 applies, record which root port the device came in on (with the machine's DMI identity, since this is per machine). Later plugs, even simultaneous ones, can then be mapped by root port.
5. **Plug timing**, which cablegram uses now. It's the fallback when nothing above applies.
6. **PD identity VID/PID against `idVendor`.** A weak hint: a dock's PD controller often has a different vendor than its hub, and UCSI firmware like the test laptop's gives no identity at all.

For USB4, the host router's `usb4_portN/link` says which host adapter carries the link. Turning that into a Type-C port still needs `usb4_portN/connector` or rule 2 or 4.

## Unresolved

- Confirmation of the test laptop's failed match: kernel dynamic debug for `drivers/base/component.c` during a replug.
- Whether root-port numbering per Type-C connector is stable across boots and firmware updates `[unverified]`; rule 4 assumes it.
