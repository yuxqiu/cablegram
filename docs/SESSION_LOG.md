# Session log

## 2026-11-30 21:10 UTC

- Researched CablePeek and the Linux alternatives to it. Findings are in `docs/linux-alternatives.md`.
- The research machine has no Type-C sysfs, so nothing was tested on hardware.

## 2026-11-30 21:50 UTC

- This laptop has Type-C sysfs (the research machine didn't). Built usbeehive 0.12.1 and ran it.
- Wrote `probe/` (`cable-probe`), which uses the usbeehive library and reports each CablePeek field as available or not, with the reason. Results are in `docs/hardware-findings.md`.
- Added `docs/RUNBOOK.md` with the nix build command.

## 2026-11-30 22:30 UTC

- Traced the 0 V in the kernel UCSI driver: the firmware reports no optional features, so the kernel never reads the charger's profiles. Sent manually through debugfs, `GET_PDOS` returns them (90 W contract). Details are in `docs/hardware-findings.md`.
- Decided on a root helper over a kernel patch (`docs/DECISIONS.md`). Proposed the architecture to the user.

## 2026-11-30 23:00 UTC

- The user agreed to the root-helper architecture (no kernel patch).
- `GET_CABLE_PROPERTY` gives values that can't be right (1 A, plug type A, 3,200 b/s), so cable data is out.
- Made the repo a Cargo workspace. Added `crates/ucsi` with 11 tests. Moved the probe to `crates/cable-probe`.

## 2026-11-30 23:40 UTC

- Captured `GET_CONNECTOR_STATUS` (RDO: profile 4, 4.5 A) and PDOs 5–7 (none). Added them as fixtures, which confirms the 90 W contract.
- Wrote `crates/cable-powerd`, the root helper. Not yet run as root.

## 2026-12-01 00:10 UTC

- `cable-powerd --once` ran as root on the hardware and gives the expected reports (90 W on `port1`).
- Added power-role handling. When the laptop supplies power, the contract is computed from the laptop's own source PDOs. 24 tests pass.

## 2026-12-01 03:10 UTC

- Built `cable-popup`:
  - pure core: card, tracker, placement
  - usbeehive I/O layer
  - GTK4 layer-shell UI
  - glib wiring
- Added `flake.nix` with packages, a dev shell, a NixOS module, a Home Manager module and checks. `nix flake check` passes.
- Added `scripts/headless-e2e.sh`, which runs the real binary in a headless sway and checks screenshots and logged card text. It caught two bugs that unit tests missed: fresh reports discarded as stale, and a missing slide-in.
- Ran thermos (two reviewers) and applied the findings. Recorded the decisions in `docs/DECISIONS.md`.
- Drafted `README.md`, with the screenshot in `docs/cards.png`.

## 2026-12-01 04:30 UTC

- Second thermos round, then fixes:
  - A flaky integration test (coarse tmpfs file times). It now passes 40 of 40 runs.
  - Device attribution recomputed from appearance times instead of claimed ahead of time.
  - Removed the stored `power_mw`.
  - `SysfsPort` became an enum, and an unknown role is an error.
  - The paging rule moved into `ucsi`, and report writing into the shared lib.
  - The helper exits with status 2 when it can't run, and the module doesn't restart it.
  - The overlay owns the sides; ports and routers are logged once.
  - Tick delays are rounded up.
  - The e2e script polls the log, derives every wait, and checks hide timing on both sides.
- All tests, clippy, `nix flake check` and the e2e script (dev and Nix builds) pass. Live start on the laptop works.
- Added an e2e check that the card slides in. It was shown to fail when the window-before-reveal fix is reverted.
- Last round-2 finding: "helper not running" is one fact in `Observation::reports` (`None`) instead of a per-port state. The tracker turns it, together with the freshness rule, into the card's power input. All checks pass again, both builds.
- The user chose to delete `crates/cable-probe` (removed completely) and add an MIT LICENSE (copyright yuxqiu). The project name is still open.

## 2026-12-01 06:00 UTC

- Renamed the project to cablegram: the crates, the binaries, `/run/cablegram`, the layer namespace, the Nix options and the README. All checks pass under the new names.
- First real-plug run by the user: the cards matched what happened on both plugs. The first plug was a monitor fault, not a cablegram bug. Recorded in `docs/hardware-findings.md`.
- The user is moving the project directory from `cable` to `cablegram`.
