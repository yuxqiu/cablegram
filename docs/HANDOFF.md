# Handoff

Last updated: 2026-12-01 09:00 UTC

## Current state

- **Workspace.**
  - `crates/ucsi`: pure UCSI encoding and decoding: typed status, two-page PDO reads.
  - `crates/cablegram-report`: the contract both binaries depend on: `PortPower` (the report file), `PortName`, report naming and atomic writing.
  - `crates/cablegram-powerd`: root helper. Its lib holds the helper's pure logic: connector mapping and building a report from UCSI answers.
  - `crates/cablegram`: card, tracker, placement (pure); sysfs_source (I/O); ui (GTK layer-shell); main (wiring).
- **Flake.** Packages, a dev shell, `nixosModules.default` (hardened `cablegram-powerd.service`) and `homeManagerModules.default` (`services.cablegram` with `sides`). `nix flake check` passes; it builds both packages with their tests and asserts on the generated units.
- **CI.** `.github/workflows/ci.yml` runs `nix flake check` on x86_64 and aarch64; it now includes Clippy and rustdoc (warnings denied) and rustfmt. `release.yml` builds both binaries for published releases.
- **Private notes.** `private/` is git-ignored and holds machine-specific findings (the ACPI analysis).
- **Tests.**
  - 77 Cargo tests pass. The fixture integration suite passed 40 of 40 release runs after the timing fix.
  - `scripts/headless-e2e.sh` passes 14 checks, on both the dev build and the Nix build: startup refusal, card text on each edge, the slide-in animation, still visible at 3.5 s, gone after 4 s plus the fade, removed on unplug in under a second, two cards stacking.
  - The fixture and slide-in checks were each shown to fail on a deliberately broken build.
- **Thermos.** Two rounds, two reviewers each. All findings applied. Decisions are in `docs/DECISIONS.md`.
- **Name, README and license.** The project is cablegram (`github:yuxqiu/cablegram`). `README.md` is written; `LICENSE` is MIT, copyright yuxqiu.
- **Hardware.** The user ran the helper and the popup on real plugs of the USB4 monitor; both showed what happened correctly (`docs/hardware-findings.md`, "First real-plug run"). Not yet checked: the NixOS and Home Manager modules on a real boot, and plugs of other devices (USB stick, phone).

## Next actions

1. User: run `sudo ./target/release/cablegram-powerd --once --output-dir /tmp/cg` and check that each port's report still matches its plug. The helper now finds a port's UCSI connector from its position among the UCSI device's ACPI children, not from `_ADR` (DECISIONS 2026-12-01). The same sysfs logic, run as a shell check, gives `port0` → 1 and `port1` → 2, the same as before.
2. User: commit, push to `github:yuxqiu/cablegram`, and watch the first CI run. The release workflow's Ubuntu package names (`libgtk4-layer-shell-dev` on 24.04) are untested until a release is published.
3. User: enable the NixOS and Home Manager modules once on a real boot.
4. Optional: confirm the port-mapping cause with kernel dynamic debug (`private/port-mapping-laptop.md`).

## Blockers

The hardware checks need the user (root, physical plugging).
