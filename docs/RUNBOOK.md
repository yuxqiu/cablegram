# Runbook

## Development shell

`nix develop` gives the Rust toolchain, the system libraries (libudev, GTK 4, gtk4-layer-shell), clippy and rustfmt from the flake-locked nixpkgs (so they match CI), and the tools `scripts/headless-e2e.sh` needs.

```sh
nix develop
cargo build
cargo test                                               # whole workspace
cargo clippy --workspace --all-targets -- --deny warnings   # as CI runs it
cargo fmt --all
nix fmt                                                  # Nix files
```

The flake only sees files in the git index, so `git add` new files before running `nix` commands.

## Tests

| Layer | Command | What it covers |
|---|---|---|
| Unit | `cargo test` | `ucsi` decoding (including captured firmware responses); `cablegram-report` file naming and JSON shape; `cablegram-powerd` connector mapping and report logic against a fake firmware; the popup's card rules, its inventory of what is plugged in (attribution, startup state, media) through the tracker, card timing, side resolution, and its settings (command line over config file, including the file the Home Manager module writes, `crates/cablegram/tests/home-manager-config.toml`) |
| Fixture integration | `cargo test -p cablegram --test source` | The popup's I/O layer against hand-built sysfs trees and report files, plus source → tracker → card end to end |
| Nix (what CI runs) | `nix flake check` | Builds both packages; runs every crate's tests (`cargo test --workspace`) in the sandbox; Clippy and rustdoc on the workspace with warnings denied; rustfmt and nixfmt; and the NixOS and Home Manager modules, asserting on the generated services and comparing the Home Manager module's config files with the TOML they must hold |
| Headless GUI | `scripts/headless-e2e.sh` | The real `cablegram` binary in a headless sway, and in niri nested in it for blur (see below) |

`scripts/headless-e2e.sh` runs the real binary against a fixture tree and "plugs" devices by editing it. It checks that:

- it refuses to start when a port has no side, when the config file has a bad value (the error names the file and line), and when the `--config` file is missing, each with status 2
- a side from the config file places a card, and `--side` wins over it
- each card appears on the right edge (grim screenshots) and says the expected text (the popup logs every card)
- the card slides in sideways from the edge (partly drawn and narrower early in the animation)
- it is still visible at 3.5 s and gone after 4 s plus the fade
- unplugging removes it before its 4 s timer would have (measured from when it was shown)
- two cards on one edge stack, and when the lower one is unplugged the upper one glides down (screenshots taken back to back catch it partway)
- a card shown after another on its edge has faded sits at the bottom edge, with no gap, at its own width
- a hub with two drives, an empty card reader and a keyboard shows three cards (the hub's and one per drive); a stick plugged into the hub after the 8 s update window gets its own card, and unplugging the hub removes it before its timer
- a hub already plugged in when the popup starts gets no cards, nor do the drives in it, but a stick plugged into it later does (the fixture links the hub's root-hub port to port0; without that link nothing is placed)
- `--blur` on sway logs that the compositor can't blur and still shows the card
- `--blur` in niri (nested in the headless sway, rendering with Mesa's software driver) gives the card's surface a blur region, and without `--blur` there is none; the check reads the libwayland protocol log (`WAYLAND_DEBUG=1`), since a solid background can't show blur
- every monitor shows the card, including one sway adds while the popup runs, and `--monitor` keeps it to the named one, also when that monitor is added while the popup runs (each output captured with `grim -o`)
- a port that appears after startup makes it exit with status 1

The whole test session's `XDG_CONFIG_HOME` is a directory under `WORK`, so your own cablegram or GTK config never changes what the checks see. It builds `target/debug/cablegram` first and exits non-zero on failure. `BIN=…` tests another binary instead (e.g. `$(nix build --print-out-paths .#cablegram)/bin/cablegram`); `WORK=…` keeps logs and screenshots there. CI doesn't run it yet: it hasn't been tried on GitHub's runners, and its screenshots are timed against the popup's animations, which assumes a machine that isn't overloaded.

## Release

1. Set `version` in `[workspace.package]` of `Cargo.toml` (every crate and the Nix packages read it from there), commit, push.
2. Publish a GitHub release tagged `vX.Y.Z` with the same version. `.github/workflows/release.yml` checks the tag against `Cargo.toml`, builds and tests both binaries for x86_64 and aarch64 on Ubuntu 24.04 (building gtk4-layer-shell 1.3.0 from source, since 24.04 doesn't package it), and uploads `cablegram-vX.Y.Z-<arch>-linux.tar.gz` with a checksum.

The binaries link GTK 4 (4.12 or newer) and gtk4-layer-shell dynamically; users need both installed.

## Run on real hardware

```sh
d=$(sudo mktemp -d)                                         # root-owned: never point root at a directory others can write
sudo ./target/debug/cablegram-powerd --once --output-dir "$d"   # one report per port
sudo sh -c 'cat "$1"/*.json' _ "$d"           # the glob must expand as root
sudo ./target/debug/cablegram-powerd                        # keeps watching; writes /run/cablegram
./target/debug/cablegram                                                  # add --side portN=left|right, or set [sides] in ~/.config/cablegram/config.toml
```

With `--blur`, a line `cablegram: drawing the cards without blur: …` at startup says which part can't blur (GTK version, `GDK_WAYLAND_DISABLE`, or the compositor). `WAYLAND_DEBUG=1 cablegram --blur 2>&1 | grep blur_region` shows the region GTK sends once a card is up.

`cablegram` shows nothing for devices already plugged in when it starts; plug something in to see a card. Each card it shows is also printed to stderr (the journal, under the Home Manager service).

A report file holds one port's power state, e.g. `{"state":"contract","role":"sink","contract":{"rdo":1132923330,"source_pdos":[…]}}`; the popup works the contract out again from the RDO and the PDOs; its name is the port.

## NixOS / Home Manager

```nix
# NixOS configuration
imports = [ cablegram.nixosModules.default ];
services.cablegram-powerd.enable = true;

# Home Manager configuration
imports = [ cablegram.homeManagerModules.default ];
services.cablegram = {
  enable = true;
  sides = { port0 = "left"; port1 = "left"; };
};
```

## Query UCSI by hand (root)

The debugfs `command` file takes one command; `response` holds the 16-byte answer, high 64 bits printed first. The kernel keeps one response per UCSI device, so hold `flock` on `command` for the pair, as `cablegram-powerd` does; otherwise a running service can swap answers with you. Connector numbers start at 1 (`port1` = 2 on the test laptop).

```sh
sudo sh -c 'cd /sys/kernel/debug/usb/ucsi/*/ && flock command sh -c "echo 0x700820010 > command && cat response"'  # partner source PDOs 1-4, connector 2
```

`crates/ucsi` encodes these commands and decodes the answers.
