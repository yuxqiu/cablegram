# Handoff

Last updated: 2026-12-01 16:01 UTC

## Current state

- **Workspace.**
  - `crates/ucsi`: pure UCSI encoding and decoding: typed status, two-page PDO reads.
  - `crates/cablegram-report`: the contract both binaries depend on: `PortPower` (the report file), `PortName`, report naming and atomic writing.
  - `crates/cablegram-powerd`: root helper. Its lib holds the helper's pure logic: connector mapping and building a report from UCSI answers.
  - `crates/cablegram`, laid out as model, view and controller: `model/` (observation types and the pure rules: card, tracker, placement, backdrop), `input/` (reads sysfs and the helper's reports into an observation; `Source`), `view/` (GTK layer-shell overlay and the blur probe, binary-only), `settings.rs` (command line over the TOML config file over the defaults, pure), `main.rs` (the controller: reads the config file, then events in, model decides, view draws).
- **Flake.** Packages, a dev shell, `nixosModules.default` (hardened `cablegram-powerd.service`) and `homeManagerModules.default` (`services.cablegram`: writes `~/.config/cablegram/config.toml` and runs `cablegram --config` on it). `nix flake check` passes; it builds both packages with their tests and asserts on the generated units.
- **CI.** `.github/workflows/ci.yml` runs `nix flake check` on x86_64 and aarch64; it now includes Clippy and rustdoc (warnings denied) and rustfmt. `release.yml` builds both binaries for published releases.
- **Private notes.** `private/` is git-ignored and holds machine-specific findings (the ACPI analysis).
- **Tests.**
  - 128 Cargo tests pass (12 for the settings layer, plus `Backdrop::fill`; each shown to kill a mutant of the merge, the file rules, the opacity defaults or the help). The fixture integration suite passed 40 of 40 release runs after the timing fix.
  - `scripts/headless-e2e.sh` passes all 34 checks: startup refusal (no side, a bad config value, a missing `--config` file), a side from the config file and `--side` winning over it, card text on each edge, the slide-in animation, still visible at 3.5 s, gone after 4 s plus the fade, removed on unplug before its 4 s timer, two cards stacking, a card after a faded one sitting at the bottom edge, exit on a port that appears after startup, `--blur` (logged and plain on sway; a blur region in nested niri, none without the flag), and cards on every monitor (a second sway output, also one added while running) or only the `--monitor` one, also when it is plugged in later.
  - The fixture, slide-in, unplug, bottom-edge and late-port checks were each shown to fail on a deliberately broken build.
- **Thermos.** Whole-codebase review iterated over several rounds (two reviewers each), including rounds by fresh reviewers given no history, until both reported no findings. The one optional item left unapplied: turning `ConnectType` back into a string match, which would undo the user's request for an enum. Decisions are in `docs/DECISIONS.md`.
- **Name, README and license.** The project is cablegram (`github:yuxqiu/cablegram`). `README.md` is written; `LICENSE` is MIT, copyright yuxqiu.
- **Hardware.** The user ran the helper and the popup on real plugs of the USB4 monitor; both showed what happened correctly (`docs/hardware-findings.md`, "First real-plug run"). Not yet checked: the NixOS and Home Manager modules on a real boot, and plugs of other devices (USB stick, phone).

## Next actions

1. User: review the uncommitted config-file and opacity change (the last two DECISIONS entries). No flags undo what the file turns on; the user said that's fine.
2. User: run `d=$(sudo mktemp -d); sudo ./target/release/cablegram-powerd --once --output-dir "$d" && sudo sh -c 'cat "$1"/*.json' _ "$d"` and check that each port's report still matches its plug. The helper now finds a port's UCSI connector from its position among the UCSI device's ACPI children, not from `_ADR` (DECISIONS 2026-12-01). The same sysfs logic, run as a shell check, gives `port0` → 1 and `port1` → 2, the same as before.
3. User: commit, push to `github:yuxqiu/cablegram`, and watch the first CI run. The release workflow (which builds gtk4-layer-shell 1.3.0 from source on Ubuntu 24.04) is untested until a release is published.
4. User: enable the NixOS and Home Manager modules once on a real boot.
5. Optional: confirm the port-mapping cause with kernel dynamic debug (`private/port-mapping-laptop.md`).

## Blockers

The hardware checks need the user (root, physical plugging).
