# Linux alternatives to CablePeek

Researched 2026-11-30. Claims come from each project's README or the cited page. Nothing here was tested on hardware: the research machine has no `/sys/class/typec`.

## What CablePeek does

[CablePeek](https://github.com/diegobruegger-prog/cablepeek) is a macOS menu bar app (Swift, MIT). It needs Apple Silicon and macOS 14 or later. When you plug something into a USB-C port, it shows a card at the screen edge next to that port. The card shows:

- the negotiated USB link speed, such as 480 Mb/s or 10 Gb/s
- the cable limit from its e-marker chip, such as 60 W
- the charging power, such as 96 W
- the Thunderbolt link speed
- the SD card bus mode
- each device behind a hub or dock, with its own speed
- best-case copy-time estimates
- an eject button for drives

All data comes from the IORegistry. The port position, `UsbLinkSpeed`, the e-marker data, `AppleSDXCSlot`, `IOThunderboltPort` and `IOPortFeaturePowerSource` are all read there. Ejecting uses DiskArbitration.

## Command-line tools

| Tool | What it shows | Notes |
|---|---|---|
| [usbeehive](https://github.com/abrauchli/usbeehive) (Rust, MIT) | Link speed per device, hub tree, e-marker, charger power profiles with the active one marked, live watts on UCSI laptops, warnings when the cable limits charging | Closest match to CablePeek's data. Has `--watch` for plug events, `--json`, `--raw` and `--sysfs-root`. An optional D-Bus daemon (`usbeehived`, bus name `org.usbeehive.Devices5`) emits a signal when a device is plugged or unplugged. Thunderbolt isn't mentioned. `cargo install usbeehive`; building needs libudev headers. |
| [libtypec](https://github.com/libtypec/libtypec): `lstypec`, `typecstatus` | Type-C ports, partners, cables, PD data | Packaged as `libtypec-utils` on Debian/Ubuntu, and also in Fedora, Gentoo and the [AUR](https://aur.archlinux.org/packages/libtypec) |
| [whatcable-linux crate](https://lib.rs/crates/whatcable-linux), [vzaliva/whatcable-linux-cli](https://github.com/vzaliva/whatcable-linux-cli) | Cable speed class, current rating, e-marker vendor | Smaller WhatCable ports |
| [cyme](https://lib.rs/crates/cyme) | Modern `lsusb` with a tree view and JSON output | Generic USB only, no Type-C or PD data |
| `lsusb -t` | Negotiated speed per device (`480M`, `10000M`, …) | Built in. The speed comes from `/sys/bus/usb/devices/*/speed` |

## GUIs that work on Wayland

- **[whatcable-gnome](https://github.com/bjuergens/whatcable-gnome)**: a GNOME Shell extension, also on [extensions.gnome.org](https://extensions.gnome.org/extension/9837/whatcable/). It works on Shell versions 45 to 48. It reads `/sys/bus/usb/devices`, `/sys/class/typec` and `/sys/class/usb_power_delivery`, decodes the PD identity and cable data, and explains what limits your charging speed. The results appear in a panel menu.
- **[Zetaphor/whatcable-linux](https://github.com/Zetaphor/whatcable-linux)**: a KDE Plasma 6 system tray widget plus a CLI.
- **[nedrichards/whatcable-linux](https://github.com/nedrichards/whatcable-linux)**: a GTK4/libadwaita app (GPL-3.0), distributed mainly as a Flatpak. It also has `--json`, `--raw` and `--usb4-debug` modes. It is the only one found that reports the negotiated Thunderbolt/USB4 speed and lane count. On Framework laptops it reads charging watts from the embedded controller through `/dev/cros_ec`. It only shows the negotiated speed for Thunderbolt/USB4 links, not for ordinary USB. The [author's post](https://www.nedrichards.com/2026/05/whatcable-framework-and-usb-c/) explains what Framework firmware does and doesn't expose.
- **[SoftCable](https://github.com/TheOwn68/SoftCable)**: a Python Tkinter (CustomTkinter) GUI that also runs data-speed, stability and power tests. Tkinter has no native Wayland support, so it runs through XWayland.

## Gaps compared with CablePeek

1. **No popup beside the port.** The Linux tools show their results in a tray menu, a panel menu or a window. On compositors that support the layer-shell protocol (Sway, Hyprland, KDE), one could be built by combining `usbeehive --watch` or its D-Bus signals with [gtk-layer-shell](https://github.com/wmww/gtk-layer-shell). GNOME doesn't support layer-shell, so there it would have to be a Shell extension. Finding where the port physically is might be possible from the kernel's `physical_location` attributes (filled from ACPI) `[unverified]`.
2. **Cable data depends on the laptop.** The kernel only fills `/sys/class/typec/portN-cable/identity` if the laptop's Type-C driver passes the data on, and many laptops don't. Linux also only reads the e-marker at the near end of the cable (SOP'); the far end (SOP'') isn't available. If a tool shows no e-marker, that doesn't prove the cable lacks one. Most cables under 60 W have no e-marker anyway, and counterfeit cables can report false values.
3. **No SD bus mode.** None of these tools show the SD card bus speed.

## Checking a machine

To see what a machine exposes, run `ls /sys/class/typec /sys/class/usb_power_delivery` and then `usbeehive --raw`. If those folders are empty, every tool above is limited in the same way.

## Recommendation by desktop

- **GNOME:** whatcable-gnome.
- **KDE Plasma:** Zetaphor's widget.
- **Sway or Hyprland:** usbeehive. For a popup next to the port, build a small layer-shell piece on top of its plug events.
