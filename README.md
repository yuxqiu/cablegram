# cablegram

cablegram shows a small card at the edge of the screen when you plug something
into a USB-C port: how fast the link is, and how much power is flowing.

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

## Build from source

You need Rust, `pkg-config`, libudev, GTK 4 and gtk4-layer-shell.

```sh
cargo build --release
sudo ./target/release/cablegram-powerd &    # optional: charging power
./target/release/cablegram --side port0=left --side port1=right
```

## Charging power needs a root helper

Linux usually knows the charging current but not the voltage, so it can't show
watts. `cablegram-powerd` asks the USB-C firmware directly, which needs root.
It only sends read-only queries and writes the results to `/run/cablegram`.
Without it, cablegram still shows link speeds. It doesn't work under kernel
lockdown. [docs/hardware-findings.md](docs/hardware-findings.md) explains why
the helper is needed.

## Limitations

- No cable ratings: Linux rarely gets the cable's chip data.
- Linux doesn't record which USB device is behind which USB-C port, so a card
  lists the devices that appear around the time of the plug. Two plugs at the
  same moment can mix them up.
- Tested on one laptop so far. Reports from other hardware are welcome.

## Development

```sh
nix develop
cargo test
scripts/headless-e2e.sh    # runs the real app in a headless compositor
```

See [docs/RUNBOOK.md](docs/RUNBOOK.md) for the test layers and debugging.

## Thanks

[CablePeek](https://github.com/diegobruegger-prog/cablepeek) for the idea and
the card design, and [usbeehive](https://github.com/abrauchli/usbeehive) for
reading USB and Type-C state.

## License

MIT, see [LICENSE](LICENSE).
