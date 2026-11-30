# Runbook

## Development shell

`shell.nix` has the Rust toolchain and the system libraries (libudev, GTK 4, gtk4-layer-shell). The flake exposes it as `devShells.default`.

```sh
nix develop            # or: nix-shell
cargo build
cargo test             # whole workspace
cargo clippy --workspace --all-targets
```

The flake only sees files in the git index, so `git add` new files before running `nix` commands.

## Tests

| Layer | Command | What it covers |
|---|---|---|
| Unit | `cargo test` | `ucsi` decoding (including captured firmware responses); `cablegram-powerd` report logic against a fake firmware; the popup's card text, tracker timing and attribution, and side resolution |
| Fixture integration | `cargo test -p cablegram --test sysfs_source` | The popup's I/O layer against hand-built sysfs trees and report files, plus source → tracker → card end to end |
| Nix | `nix flake check` | Builds both packages (running their tests in the sandbox) and evaluates the NixOS and Home Manager modules, asserting on the generated services |
| Headless GUI | `scripts/headless-e2e.sh` | Runs the real `cablegram` binary in a headless sway against a fixture tree and "plugs" devices by editing it. Checks:
  - it refuses to start when a port has no side
  - each card appears on the right edge (grim screenshots) and says the expected text (the popup logs every card)
  - the card slides in (partly drawn early in the animation)
  - it is still visible at 3.5 s and gone after 4 s plus the fade
  - unplugging removes it in under its 4 s
  - two cards on one edge stack Exits non-zero on failure. `BIN=…` tests another binary (e.g. `$(nix build --print-out-paths .#cablegram)/bin/cablegram`); `WORK=…` keeps logs and screenshots there. |

## Run on real hardware

```sh
sudo ./target/debug/cablegram-powerd --once --output-dir /tmp/cablegram-test   # one report per port
cat /tmp/cablegram-test/*.json
sudo ./target/debug/cablegram-powerd                                           # keeps watching; writes /run/cablegram
./target/debug/cablegram                                                  # add --side portN=left|right as needed
```

`cablegram` shows nothing for devices already plugged in when it starts; plug something in to see a card. Each card it shows is also printed to stderr (the journal, under the Home Manager service).

A report file holds one port's power state, e.g. `{"state":"contract","role":"sink","contract":{…},"power_mw":90000,"source_pdos":[…]}`; its name is the port.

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
