# Runbook

## Development shell

`nix develop` gives the Rust toolchain, the system libraries (libudev, libxkbcommon, fontconfig, Wayland), clippy and rustfmt from the flake-locked nixpkgs (so they match CI), and the tools `scripts/headless-e2e.sh` needs. It sets `LD_LIBRARY_PATH` to the Wayland, Vulkan and EGL loaders, which the packaged binary finds through its rpath, so a `cargo build` binary runs too, but only inside the shell: on NixOS, outside it, the binary can't load libwayland-client and exits with status 2 saying so. The GPU driver comes from the system: NixOS `hardware.graphics`, or Mesa elsewhere.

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
| Unit | `cargo test` | `ucsi` decoding (including captured firmware responses); `cablegram-report` file naming and JSON shape, the kernel text rules (`kernel_text`) and log line format and journal check (`log_setup`); `cablegram-powerd` connector mapping and report logic against a fake firmware; the popup's card rules, its inventory of what is plugged in (attribution, startup state, media), directly and through the tracker, card timing, side resolution, and its settings (command line over config file, including the file the Home Manager module writes, `crates/cablegram/tests/home-manager-config.toml`) |
| Fixture integration | `cargo test -p cablegram --test source --test pipeline` | The popup's I/O layer against hand-built sysfs trees and report files, and what it logs (`source`); source → tracker → card end to end (`pipeline`); the fixture is `tests/common/mod.rs` |
| Nix (what CI runs) | `nix flake check` | Builds both packages; runs every crate's tests (`cargo test --workspace`) in the sandbox; Clippy and rustdoc on the workspace with warnings denied; rustfmt and nixfmt; and the NixOS and Home Manager modules, asserting on the generated services and comparing the Home Manager module's config files with the TOML they must hold |
| Headless GUI | `scripts/headless-e2e.sh` | The real `cablegram` binary in a headless sway, and in niri nested in it for blur (see below) |
| GPU | `scripts/gpu-translucency-check.sh` | The cards' translucency on the real GPU, with Vulkan and with OpenGL (see below) |

`scripts/headless-e2e.sh` runs the real binary against a fixture tree and "plugs" devices by editing it. It checks that:

- it starts when a port has no usable side (it takes the left), and refuses to start when the config file has a bad value (the error names the file and line), when the `--config` file is missing, when the report directory can't be watched, without libwayland-client (skipped for a `BIN` that finds it through its RUNPATH), without a GPU driver, and without a font, each with status 2; with no compositor at `WAYLAND_DISPLAY` it exits with status 1, so a service restart can try again
- the card's font is the one fontconfig picks for `sans-serif`, with the configuration's rules applied
- a side from the config file places a card, and `--side` wins over it
- each card appears on the right edge (grim screenshots) and says the expected text (the popup logs every card)
- nothing shows 1 s after a plug, before its reading has settled; then the card slides in sideways from the edge (partly drawn and narrower early in the animation)
- it is still visible at 3.5 s and gone after 4 s plus the slide-out, and it leaves by sliding off the screen edge (screenshots taken back to back catch it cut off by the edge)
- unplugging removes it before its 4 s timer would have (measured from when it was shown)
- two cards on one edge stack, and when the lower one is unplugged the upper one glides down once it has slid out (screenshots taken back to back catch it partway)
- a card shown after another on its edge has left sits at the bottom edge, with no gap, at its own width
- a hub with two drives, an empty card reader and a keyboard shows three cards (the hub's and one per drive); a stick plugged into the hub after the 8 s update window gets its own card, and unplugging the hub removes it before its timer
- a drive in a USB-A socket (a USB 3 pair of root-hub ports joined as peers) gets a card named after the socket, on the side `--side` sets by the pair's other name, and loses it when taken out
- a hub already plugged in when the popup starts gets no cards, nor do the drives in it, but a stick plugged into it later does (the fixture links the hub's root-hub port to port0, so the cards are port0's; without that link they would be its socket's)
- `--blur` on sway logs that the compositor can't blur and still shows the card
- `--blur` in niri (nested in the headless sway, rendering with Mesa's software driver) gives the card's surface a blur region, and without `--blur` there is none; the check reads the libwayland protocol log (`WAYLAND_DEBUG=1`), since a solid background can't show blur
- every monitor shows the card, including one sway adds while the popup runs, and `--monitor` keeps it to the named one, also when that monitor is added while the popup runs (each output captured with `grim -o`)
- a port that appears after startup, with a side set for it before it existed, gets its cards on that side, and the popup keeps running

The whole test session's `XDG_CONFIG_HOME` is a directory under `WORK`, so your own cablegram config never changes what the checks see. The popup draws with OpenGL on Mesa's software driver (`WGPU_BACKEND=gl LIBGL_ALWAYS_SOFTWARE=1`), since the headless sway has no GPU, and draws the cards in Fira Sans from the dev shell (`CABLEGRAM_E2E_CARD_FONTS`, through a fontconfig file under `WORK`), so the screenshots don't depend on the machine's fonts. It builds `target/debug/cablegram` first and exits non-zero on failure. `BIN=…` tests another binary instead (e.g. `$(nix build --print-out-paths .#cablegram)/bin/cablegram`); `WORK=…` keeps logs and screenshots there. CI doesn't run it yet: it hasn't been tried on GitHub's runners, and its screenshots are timed against the popup's animations, which assumes a machine that isn't overloaded.

`scripts/gpu-translucency-check.sh` runs the popup in a headless sway that renders on the GPU (`DRM_DEVICE`, default `/dev/dri/renderD128`), with `--opacity 0.5`, once per wgpu backend (`BACKENDS`, default `vulkan gl`). It checks that the colour inside a card is the fill blended over the background, on two backgrounds: a surface format with a 2-bit alpha channel makes the cards nearly opaque and fails it. It logs the adapter and the surface format iced_wgpu picked. Run it after changing the iced version or the `[patch.crates-io]` section; the software renderer of the headless e2e doesn't offer such formats.

### README screenshot

`docs/cards.png` is the display card and the stick card from an e2e run, cropped with the 14 px screen margin around each and joined side by side, centred vertically:

```sh
WORK=$PWD/target/e2e scripts/headless-e2e.sh
S=target/e2e/shots
nix shell nixpkgs#imagemagick -c sh -c "
  bg=\$(magick $S/display.png -format '%[pixel:p{800,100}]' info:)
  magick $S/display.png -crop 257x112+0+792 +repage target/a.png
  magick $S/stick.png -crop 209x93+1391+811 +repage target/b.png
  magick -background \"\$bg\" -gravity Center target/a.png -size 24x1 xc:\"\$bg\" target/b.png +append -strip docs/cards.png && rm target/a.png target/b.png"
```

The crop boxes come from `magick $S/display.png -fuzz 4% -trim info:` (and the same for `stick.png`), grown by 14 px on each side; redo them if the card text changes.

## Release

1. Set `version` in `[workspace.package]` of `Cargo.toml` (every crate and the Nix packages read it from there), commit, push.
2. Publish a GitHub release tagged `vX.Y.Z` with the same version. `.github/workflows/release.yml` checks the tag against `Cargo.toml`, builds and tests both binaries for x86_64 and aarch64 on Ubuntu 22.04, so they need glibc 2.35 or newer, and uploads `cablegram-vX.Y.Z-<arch>-linux.tar.gz` with a checksum.

What users need to run the binaries is in README.md ("Other distributions").

## Run on real hardware

```sh
d=$(sudo mktemp -d)                                         # root-owned: never point root at a directory others can write
sudo ./target/debug/cablegram-powerd --once --output-dir "$d"   # one report per port
sudo sh -c 'cat "$1"/*.json' _ "$d"           # the glob must expand as root
sudo ./target/debug/cablegram-powerd                        # keeps watching; writes /run/cablegram
./target/debug/cablegram                                                  # add --side portN=left|right (or usbX-portY=... for a USB socket), or set [sides] in ~/.config/cablegram/config.toml
```

At startup, `cablegram` logs the GPU adapter and the font it uses. With `--blur`, a line `cablegram: drawing the cards without blur: …` says why the compositor can't blur. `WAYLAND_DEBUG=1 cablegram --blur 2>&1 | grep blur_region` shows the regions sent once a card is up. `RUST_LOG=iced_wgpu=info` adds wgpu's adapter and surface-format choice. cablegram prefers the low-power GPU; `WGPU_POWER_PREF=high` picks the other, and `WGPU_BACKEND=gl` or `vulkan` picks the backend.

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
