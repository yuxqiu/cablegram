# cablegram

cablegram shows a small card at the edge of the screen when you plug something
into a USB port: how fast the link is and, on USB-C, how much power flows.

![A USB4 display at 40 Gb/s charging at 90 W, and a USB stick stuck at 480 Mb/s](docs/cards.png)

It's a Linux take on [CablePeek](https://github.com/diegobruegger-prog/cablepeek)
for macOS. It needs a Wayland compositor with layer-shell support (Sway,
Hyprland, niri, KDE Plasma; not GNOME) and a GPU driver (Vulkan or OpenGL).

## What you see

- A card a moment after you plug something in, once it has finished
  connecting.
- For a hub, dock or monitor: one card for it, plus a card for anything in
  it worth knowing about: a drive with something in it, a USB 3 device stuck
  at USB 2 speed, or a device your system blocks (e.g. usbguard).
- Nothing for what was already plugged in when cablegram started, but a card
  for what you plug into it later.

## Install on NixOS

```nix
# flake.nix
inputs.cablegram.url = "github:yuxqiu/cablegram";

# NixOS: the helper that reads charging power
imports = [ inputs.cablegram.nixosModules.default ];
services.cablegram-powerd.enable = true;

# Home Manager: the cards
imports = [ inputs.cablegram.homeManagerModules.default ];
services.cablegram = {
  enable = true;
  sides = { port1 = "right"; };   # see "Settings"
};
```

With Home Manager on another distribution, also enable
`targets.genericLinux.gpu`.

## Other distributions

Each GitHub release has binaries for x86_64 and aarch64 (glibc 2.35 or newer,
e.g. Ubuntu 22.04). They need libwayland, libxkbcommon, libudev, fontconfig
with a font, and a Vulkan or EGL driver.

To build from source you need Rust 1.89 or newer, `pkg-config` and the
development files of libudev, libxkbcommon, fontconfig and Wayland (Debian
and Ubuntu: `libudev-dev libxkbcommon-dev libfontconfig1-dev
libwayland-dev`). On NixOS, build inside `nix develop` or run
`nix run .#cablegram`.

```sh
cargo build --release
sudo ./target/release/cablegram-powerd &   # optional: charging power
./target/release/cablegram
```

## Settings

cablegram reads `~/.config/cablegram/config.toml` if it exists (or the file
given with `--config`). Every key is optional:

```toml
monitors = ["eDP-1"]   # only these monitors; default: all
blur = true            # blur behind the cards, where the compositor can
opacity = 0.86         # card opacity, 0 to 1

[sides]                # which screen edge a port's cards use; default: the firmware's, else left
port1 = "right"        # a USB-C port
usb3-port6 = "right"   # a USB-A socket
```

To find a port's name, plug something in and look at the log
(`journalctl --user -u cablegram`): each card's line names it.

Every key also has a command-line flag (`--monitor`, `--blur`, `--opacity`,
`--side port1=right`), which wins over the file. Blur works on niri 26.04,
Hyprland 0.56 and KDE Plasma 6.7 or newer.

## Charging power

Linux usually knows the charging current but not the voltage. The helper,
`cablegram-powerd`, asks the USB-C firmware; it needs root, and only reads.
Without it, cards still show link speeds. It needs Linux 6.6 or newer and
doesn't work under kernel lockdown.

## Limitations

- No cable ratings: Linux rarely knows what the cable supports.
- Many laptops don't tell Linux which USB-C port a device came through. A
  USB-A plug right after a USB-C plug can then land on the USB-C card, and a
  device added to a dock that was there at login gets a card named after a
  USB socket (e.g. `usb3-port2`). See [docs/port-mapping.md](docs/port-mapping.md).
- A built-in webcam or Bluetooth adapter that reconnects can get a card on
  some laptops.
- The card doesn't say a monitor is a display.
- Tested on one laptop so far. Reports from other hardware are welcome.

## Development

```sh
nix develop
cargo test
scripts/headless-e2e.sh    # runs the real app in a headless compositor
```

Design decisions are in [docs/DECISIONS.md](docs/DECISIONS.md).

## Thanks

[CablePeek](https://github.com/diegobruegger-prog/cablepeek) for the idea and
the card design, and [usbeehive](https://github.com/abrauchli/usbeehive) for
watching USB and Type-C state.

## License

MIT, see [LICENSE](LICENSE).
