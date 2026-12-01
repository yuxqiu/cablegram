# cablegram

cablegram shows a small card at the edge of the screen when you plug something
into a USB-C port: how fast the link is, and the power the two sides agreed on.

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

`blur.enable = true;` blurs what is behind the cards, and `blur.opacity`
(0 to 1, default 0.8) sets how opaque they are over it. Blur needs GTK 4.24
and a compositor that supports background blur for apps: niri 26.04,
Hyprland 0.56 or KDE Plasma 6.7 and newer, not Sway. Where blur isn't
possible, cablegram logs why and draws the usual cards.

## Build from source

You need Rust 1.89 or newer, `pkg-config`, libudev, GTK 4 and gtk4-layer-shell.

```sh
cargo build --release
sudo ./target/release/cablegram-powerd &    # optional: charging power
./target/release/cablegram --side port0=left --side port1=right   # also: --blur, --blur-opacity, --monitor
```

Prebuilt binaries for x86_64 and aarch64 are attached to each GitHub
release. They need GTK 4.12 or newer and gtk4-layer-shell installed (Ubuntu
packages it from 24.10).

## Charging power needs a root helper

Linux usually knows the charging current but not the voltage, so it can't show
watts. `cablegram-powerd` asks the USB-C firmware directly, which needs root.
It only reads, never changes anything. Without it, cablegram still shows link
speeds. It needs Linux 6.6 or newer and doesn't work under kernel lockdown.

## Limitations

- No cable ratings: Linux rarely gets the cable's chip data.
- On some laptops, plugging into two ports at the same moment can show a
  device on the wrong card.
- Nothing appears for a device plugged into a dock or monitor later.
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
