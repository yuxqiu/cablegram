# cablegram

cablegram shows a small card at the edge of the screen when you plug something
into a USB-C port: how fast the link is, and the power the two sides agreed on.
A dock or monitor gets one card; a drive in it, or a device stuck below its
speed, gets its own, even when you add it later.

![A USB4 display at 40 Gb/s charging at 90 W, and a USB stick stuck at 480 Mb/s](docs/cards.png)

It's a Linux take on [CablePeek](https://github.com/diegobruegger-prog/cablepeek)
for macOS. It runs on Wayland compositors with layer-shell support (Sway,
Hyprland, niri, KDE Plasma; not GNOME).

## Install on NixOS

Add the flake input:

```nix
inputs.cablegram.url = "github:yuxqiu/cablegram";
```

Enable the power helper in your NixOS configuration, and the card in Home
Manager:

```nix
# NixOS
imports = [ inputs.cablegram.nixosModules.default ];
services.cablegram-powerd.enable = true;

# Home Manager
imports = [ inputs.cablegram.homeManagerModules.default ];
services.cablegram = {
  enable = true;
  sides = { port0 = "left"; port1 = "right"; };  # screen edge per port
};
```

Port names are the ones in `/sys/class/typec`. If cablegram can't tell which
side a port is on, it refuses to start and says which `sides` entry to add.

Cards show on every monitor, including one you plug in. To keep them to
some, list their connector names: `monitors = [ "eDP-1" ];`.

`blur = true;` blurs what is behind the cards. `opacity` (0 to 1) sets how
opaque the cards are, with or without blur; unset, it is 0.86, or 0.8 over a
blur. Blur needs GTK 4.24 and a compositor that supports background blur for
apps: niri 26.04, Hyprland 0.56 or KDE Plasma 6.7 and newer, not Sway. Where
blur isn't possible, cablegram logs why and draws the usual cards.

## Build from source

You need Rust 1.89 or newer, `pkg-config`, libudev, GTK 4 and gtk4-layer-shell.

```sh
cargo build --release
sudo ./target/release/cablegram-powerd &    # optional: charging power
./target/release/cablegram --side port0=left --side port1=right   # also: --blur, --opacity, --monitor
```

Prebuilt binaries for x86_64 and aarch64 are attached to each GitHub
release. They need GTK 4.12 or newer and gtk4-layer-shell installed (Ubuntu
packages it from 24.10).

## Configuration

cablegram reads `$XDG_CONFIG_HOME/cablegram/config.toml` (usually
`~/.config/cablegram/config.toml`) if it exists, or the file you name with
`--config PATH`. Every key is optional:

```toml
monitors = ["eDP-1"]          # like --monitor; without it, every monitor
report-dir = "/run/cablegram" # like --report-dir
blur = true                   # like --blur
opacity = 0.65                # like --opacity; 0.86 if not set, 0.8 over a blur

[sides]                       # like --side port0=left; keep tables last
port0 = "left"
port1 = "right"
```

Command-line flags win over the file, setting by setting: `--side
port1=left` changes only port1 and keeps the file's other ports, while
`--monitor` replaces the file's whole `monitors` list. A key cablegram
doesn't know, or a value it can't use, stops it with an error that names the
file and line. A flag can't switch off what the file switches on (blur, or a
`monitors` list); to run without the file's settings, name another file with
`--config`. The Home Manager module writes this file from its options, so
with the module on, set them there rather than in the file.

## Charging power needs a root helper

Linux usually knows the charging current but not the voltage, so it can't show
watts. `cablegram-powerd` asks the USB-C firmware directly, which needs root.
It only reads, never changes anything. Without it, cablegram still shows link
speeds. It needs Linux 6.6 or newer and doesn't work under kernel lockdown.

## Which devices get a card

- Whatever you plug into the port gets one card: its own speed, and the
  charging power.
- Behind a hub, dock or monitor, a device gets its own card when:
  - it's a drive with something in it, including a card you put into a
    reader later; or
  - it's a USB 3 device you plugged in that is held to USB 2 by its own
    socket or cable.
- Everything else behind it gets no card: keyboards, webcams, audio, network
  adapters, empty card readers, and the dock's or monitor's built-in parts.
  When the whole port runs at USB 2 (some monitors switch their hub to USB 2
  to give the display all four lanes), the port's card shows that once.

## Limitations

- No cable ratings: Linux rarely gets the cable's chip data.
- On some laptops, plugging into two ports at the same moment can show a
  device on the wrong card. If that device is a hub, what you plug into it
  later is shown for the wrong port too, until you unplug it.
- What was plugged in when cablegram started gets no cards, but what you
  plug into it later does, on laptops whose firmware links USB ports to
  USB-C ports. Without that link (the test laptop has none), a dock or
  monitor already plugged in at login gets no cards for devices plugged
  into it later; replug it to get them.
- The card doesn't say a monitor is a display: the test laptop's USB-C
  firmware doesn't report DisplayPort mode to Linux.
- Tested on one laptop so far. Reports from other hardware are welcome.

## Development

```sh
nix develop
cargo test
scripts/headless-e2e.sh    # runs the real app in a headless compositor
```

## Thanks

[CablePeek](https://github.com/diegobruegger-prog/cablepeek) for the idea and
the card design, and [usbeehive](https://github.com/abrauchli/usbeehive) for
reading USB and Type-C state.

## License

MIT, see [LICENSE](LICENSE).
