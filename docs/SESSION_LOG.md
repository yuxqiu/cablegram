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

## 2026-12-01 08:00 UTC

- Researched mapping USB-C ports to devices (`docs/port-mapping.md`). The ACPI dump points to a USB4 port-number mismatch that blocks the kernel's link on the test laptop; the details are in the git-ignored `private/`.
- cablegram now uses the kernel's `connector` links when present and skips built-in USB ports.
- The README and the card wording were refined, the screenshot regenerated, and the project formatted with rustfmt.
- Added CI (`nix flake check`, with clippy, doc and fmt checks) and a release workflow, modelled on headup.

## 2026-12-01 09:30 UTC

- Third thermos round on the staged changes. Fixed:
  - The release job, which depended on a package Ubuntu 24.04 doesn't have. It now builds gtk4-layer-shell 1.3.0 from source.
  - Root-port detection now uses usbeehive's `port` view and a `ConnectType` enum, replacing a hand-built path rule.
  - `device_owners` is split into its two rules.
  - The USB4 link lookup moved to the call site.
  - The version lives in one place, `[workspace.package]`.
  - Doc drift and the broken RUNBOOK table.
  - Nix files are formatted with nixfmt, with a check.
- Removed `shell.nix`. The dev shell is in `flake.nix` and includes the e2e tools; `scripts/headless-e2e.sh` runs inside `nix develop`.
- All checks pass: 74 tests, `nix flake check`, the e2e script and actionlint.

## 2026-12-01 09:00 UTC

- The helper now finds a port's UCSI connector the way the kernel does: the port's position among the UCSI device's ACPI children, sorted by `device:<hex>` number. It fails if a child has a `_HID` name. The old `_ADR` read matched on the test laptop only by convention. The doc comment's claim of a `reg` fallback was wrong for v6.18 and is gone.
- Pure rule `ucsi_connector_for_node` with 3 tests. The order test was shown to fail when the sort is by name rather than by number. The sysfs I/O, run as a shell check on the live machine, gives the same mapping as before. The real binary still needs a root run.
- README: Linux 6.6 requirement. DECISIONS: debugfs stability and the connector mapping.
- Split the helper/popup contract into `crates/cablegram-report`; `cablegram` no longer depends on `cablegram-powerd`. Tests unchanged (77), clippy, doc and fmt clean.
- Removed the shared `is_plugged`: each process checks `partner.is_some()` with its own reason; `cablegram-report` is now only the file contract (DECISIONS, replacing the 'plugged in' entry).
- Thermos round on the whole codebase. Fixed: root helper writing through a planted symlink in a user-writable `--output-dir` (now `create_new` on a per-process temp name); popup subscribing after its first reading; popup silently dropping ports that appear after startup (now exits 1 for a restart); helper's exit-2 check not detecting unmounted debugfs or lockdown; timer delay measured from before the reading. Refactors: tracker card lifecycle as `CardState`, rules as `Plug` methods, `Arrivals`; `Card::new`, `Contract::negotiated`, `SysfsPort::new`, `UcsiDebugfs`, `DeviceId::usb/usb4`, `Display for PortName`, firmware positions read once. README mentions release binaries' dependencies. The e2e script builds before testing and checks the late-port exit (shown to fail on a broken build).
- Thermos rounds 2 and 3: `read_at` handed to `register_plugs` explicitly, `Arrival` enum, linked devices found by key, UCSI debugfs path derived from the mount point, one home for the UCSI child check, RUNBOOK glob expanded as root. Round 3: no findings from either reviewer.
- Fresh-reviewer thermos round (no history given): CI now runs `cargo test --workspace` (the `ucsi` and `cablegram-report` tests never ran in CI); a faded card's revealer gives up its slot, so a later card on the same edge sits at the bottom edge (it floated 72 px up; new e2e check, shown to fail without the fix); `Card.detail: Option<String>` replaces `lines: Vec<String>`; sides live in `App`, not `Overlay`; e2e step 5 no longer sleeps a tuned 0.5 s; tests use `tempfile`; RUNBOOK's report example and the lockdown note match the code.
- Card content (user request): dropped the copy time; added "USB 3 device on a USB 2.0 link", charger headroom and the USB4 protocol and lanes. Cards are built as `CardFacts` (what is true) then `render` (wording, one order). `DeviceKind` carries the declared USB version and the USB4 link; `DeviceId` is an enum. New screenshot in `docs/cards.png`.
- Fresh-reviewer round 2: EPR contracts now fail loudly (4-bit RDO object position; 3 bits wrapped 36 V position 9 onto the 5 V PDO); the popup's late-port exit goes through `run`'s error path; edge windows are a two-field struct; e2e has one image-measure helper and one wait-for-exit helper, plugs meant as separate `PLUG_LOOKBACK` apart, and checks stacking by height.
- Card lines (user request): the card text is `lines: Vec<String>`, packed from whole facts (≤ 44 characters, breaking only between facts; power on its own line). `LinkFact` and `PowerFact` replace one `Fact` enum. `sysfs_source` split into an I/O layer and a pure `attr` module for the kernel's attribute formats (with unit tests); `Usb4Link` stores the lane speed; `DeviceKind::Usb { class, declared }`; the unreadable-router log forgets routers that are gone.
- Fresh-reviewer round 3: the held-back-link fact reads the BOS SuperSpeed capability (bcdUSB is 2.10 in USB 2.0 mode, USB 3.2 §9.6.1; the earlier premise was wrong); a PDO page keeps at most the PDOs it asked for; the popup exits 2 (no restart) when it can't run; USB4 facts come from the router one cable away. `sysfs_source` is now `sysfs` (ports, devices, pure `attr` parsers) and `reports`, combined by `observation::Source`; the fixture tests are `tests/source.rs`.
- Fresh-reviewer round 4: PDO lists checked against USB-PD's source order (the kernel's tcpm rules), since debugfs hides the response length; the e2e unplug check measures from when the card was shown (it could not fail before; shown to fail now); `Device::link_kbps()` replaces a stored total that could disagree with the USB4 lanes; `PowerFact::PoweringPd`/`PoweringNoPd`; a `usb_class` helper; stale doc comment and DECISIONS path fixed.
- Fresh-reviewer round 5: bug review had no high or medium findings (one wrong comment, fixed: the kernel prints "12" for `USB_SPEED_UNKNOWN`). Quality: `Response::pdos` returns decoded `Pdo`s and `Contract::negotiated` takes them, so raw PDO words stay inside `ucsi`; `Pdo::fixed_power_mw` shares the mW formula with `Contract`; `LinkFact::Usb4(Usb4Link)`.
- Fresh-reviewer round 6: bug review found no code bugs (fixed the bcdUSB claim left in hardware-findings.md); quality: a misplaced doc comment on `Pdo::fixed_power_mw`, and `CardFacts` is an enum (`Device` / `Power`) so a power card can't carry a link and a device card mentions power only when charging.
- Fresh-reviewer round 7: bug review found nothing. Quality: power-only cards render straight from `PowerState` (`PowerHeadline`/`PowerFact` gone); `ucsi::SourcePdos` can only be built through the order check and is the report's field type, so the popup refuses a report with badly ordered PDOs too; `Source::first_reading` returns the firmware positions with the first reading instead of relying on call order.
- Stored the USB topology explanation: docs/usb-topology.md (neutral example, kernel sources) and private/usb-topology-laptop.md (this laptop's tree). Fresh-reviewer round 8: quality no findings; bugs none above low (README said power "flowing", it is the agreed contract; the report-time comment claimed old reports are dropped, they count as missing instead). Both fixed.
- Fresh-reviewer round 9: quality no findings; bugs none above low. Fixed: `rust-version = "1.89"` (`File::lock` is stable from 1.89.0, checked in the 1.88.0/1.89.0 std source) and README; the 90 W test fixtures select PDO 2 of their two PDOs. Kept "Charging at 90 W" (user's choice, DECISIONS).
- Connector numbering counts only present ACPI children (`_STA` present or functional, or no `_STA`), as the kernel's `acpi_get_next_present_subnode` does; the earlier entry cited the wrong walker. Test shown to fail without the filter.
- Journal card lines escape control characters (device names come from descriptors); tracker comment names CablePeek's README.
- Brought the blur work (`--blur` / `services.cablegram.blur`, from the blur worktree) into this checkout on top of the newer code; the blurred card's fill is 0.8 (user: 0.8 or more for anyone who just turns blur on).
- Card headline is the link at the plug (user request): USB4 router, else the fastest USB device on a root-hub port; a slow drive with a medium behind it gets its own line; empty card readers are never shown. Devices carry `UsbPosition` and storage carries `Medium` (block device size). Round-11 fixes: "20.0 W" now rounds to "20 W"; reports store the RDO and the popup works the contract out (`ucsi::PdContract`); `placement::Sides` holds the late-port rule.
- Round 12: the popup now watches `block` uevents, so a drive's disk appearing after usb-storage's scan delay (or a medium going into a card reader) triggers a reading, and the slow-drive line shows (it rarely did). `SlowLink` holds the "below 1 Gb/s" rule once; unused `Contract` accessors removed. Popup source reorganised as `model/`, `input/`, `view/` and `main.rs` (user request).
- Round 13: both fresh reviewers found no code bugs and nothing structural; fixed three stale comments (`resolve_sides` doc placement, the report-format type list, e2e constant paths).
- Multiple monitors (user request): cards show on every monitor by default, following monitors as they come and go; `--monitor` / `services.cablegram.monitors` limits them. Blur opacity is an option (`--blur-opacity`, `services.cablegram.blur.opacity`; HM `blur` is now `{ enable; opacity; }`). New e2e step with a second headless sway output, shown to fail without `set_monitor`.
- Round 14: a monitor named with `--monitor` and plugged in later was never picked up (GDK lists it before its connector name arrives); each monitor's `notify::connector` now re-matches, the log lists connected monitors when none matches, and an e2e check covers it (shown to fail without the fix). The HM blur opacity is unset by default, so 0.8 lives only in `FillOpacity::DEFAULT`.
- Round 15: an unplugged monitor's windows are freed (the fade handler holds them weakly); HM refuses blur.opacity without blur.enable (assertion, checked); the blur choice is made once (the blurred card CSS is loaded or not, no window class); monitor watching lives in `view::watch_monitors`.
- Round 16: no medium or high findings. Fixed: two fades on one edge no longer cut each other short (a fading sibling counts as showing); the card's log line is `Display for Card` in the model, with a unit test for its format and escaping.
- Round 17: bug review no findings. Quality: both card fills come from the model (`Backdrop::fill`, `FillOpacity::PLAIN`) and the view writes the fill rule once; `Contract::object_position`, read only by a test, removed.
- Round 18: both fresh reviewers found nothing to fix (bug: no findings; quality: no do-this). Applied two optional items: `PowerState::PdCharging(Charging)`, and the placement module doc names monitors too. Declined folding `CompositorBlur` into `BlurBlocker`: it would move the pure, tested compositor check into the untestable Wayland probe.

## 2026-12-01 14:43 UTC

- Config file for the popup (user request): `$XDG_CONFIG_HOME/cablegram/config.toml` or `--config PATH`, TOML via serde, unknown keys refused, errors exit 2 naming the file and line. The command line wins per setting (`--side` per port, `--monitor` the whole list, `--blur-opacity` the opacity and turns blur on). Pure `settings::parse_config` / `settings::resolve`; defaults only in `resolve`.
- Home Manager module writes the file with `pkgs.formats.toml`, runs `cablegram --config` on it, and restarts on change (`X-Restart-Triggers`). `nix/checks.nix` compares the generated files with expected TOML; one is a fixture the Rust tests parse.
- e2e: popup's `XDG_CONFIG_HOME` isolated under `WORK`; three new checks (34 total). 128 Cargo tests; mutation checks on the settings tests and the Home Manager check.
- Thermos round 1 fixed: stray `--help` description, wrong `NoConfigDir` text, `--blur-opacity` needing `--blur` against the per-setting rule, the general merge collapsed into `resolve`, Python dropped from checks.nix, wrong clap-default reason in DECISIONS.

## 2026-12-01 16:01 UTC

- User feedback on the config work: `--blur-opacity` became `--opacity` (file `opacity`, Home Manager `services.cablegram.opacity`), the fill of every card, blurred or not; it no longer turns blur on. Unset, the fill is the drawn backdrop's default (0.86 plain, 0.8 blurred), one rule in `Backdrop::fill`. `blur` is a boolean in the file and Home Manager (was `blur.enable`); the "opacity needs blur.enable" assertion is gone.
- The Home Manager module leaves unset options out of the generated file; checks cover an empty file, sides only, opacity only, and the fixture.
- No flags to undo what the file turns on (user: fine).
## 2026-12-01 16:52 UTC

- Question from the user: can several cards show at once? Several ports already each showed a card, stacked on their edge. A hub or dock on one port showed one card. The user chose to rework that case.
- Cards are per device now (DECISIONS, last three entries):
  - The device at the port gets the port's card, with its own link and the port's power. Other devices get a card when they hold a medium or are held back (`card::port_cards`, one pure rule). The rule was confirmed by the user, with examples now in tests.
  - Devices behind a hub are matched through the USB tree (`Attachment`), so devices hot-plugged into a dock get cards.
  - Each card has its own timer, and unplugging the port hides all of its cards.
  - The view is a flat column whose slots close smoothly. `CardFacts` is gone.
- The new e2e reflow check found that a card above a removed one floated in place, as it already did at HEAD. The column is now packed at the bottom.
- A DisplayPort "display" fact was left out: UCSI firmware without `UCSI_CAP_ALT_MODE_DETAILS` (the test laptop's) exposes no partner alt modes.
- Mutation checks:
  - Seven model mutants are caught by the tests.
  - Six e2e mutants are caught: a slot that closes at once, no topology, device cards only in the update window, a card that rises out of its slot instead of sliding in, and each half of the fix for a stretched card.
  - One equivalent mutant led to removing a redundant guard.
- Thermos rounds 3 and 4 on the rework. Round 3 fixed a card reader that didn't show again on a second insert; the tracker now keeps one card map (`port_cards`) instead of two stores; `CardId` got a text form, now in journal lines; e2e measuring has one home; DECISIONS wording fixed.
- Rounds 5–6 fixed: an unreadable root device dropped with what is behind it (it left its children unplaced); `owner` is one hop and fails loudly otherwise; the sideways slide-in, lost to the closed slot keeping the card unmapped (e2e step 3 now checks the direction); a narrow card stretched to the width of a wide one that had gone (the window keeps its width while mapped, and a crossfaded revealer still asks for width; e2e step 6 checks it); the revealer rules have one home each. Left for the user: the pile of held-back cards behind a hub on USB 2, and a card reader plugged straight into the port.
- Rounds 7–8 found nothing above low: `is_closed` gives the revealer state one home; a card hidden before it was mapped keeps its slide; e2e step 6 now checks it covered the mapped-window case.
- fmt, clippy, 124 Cargo tests, e2e (40 checks) and `nix flake check` pass. Nothing committed; the new `crates/cablegram/src/model/card/tests.rs` is marked intent-to-add (`git add -N`) so the flake sees it.

## 2026-12-01 18:58 UTC

- The user asked for a proper watcher of devices and events, independent of the cards, so that startup state is tracked, and for research into which held-back devices deserve a card.
- New `model/inventory.rs` (`Inventory`, `Plug`, `Change`, `PowerReport`). It keeps plugs, arrivals, placement, media and power, including startup state, and reports `Unplugged` and `MediumIn`. `model/tracker.rs` now holds only the card states: startup cards are seeded as seen, and a medium going into the device at the port shows the port's card again.
- Unlinked devices present at startup belong to the one port in use then, decided once at startup.
- Held-back cards now need the device to be plugged in by the user (`removable` not "fixed") and the port to reach SuperSpeed.
  - Evidence: kernel `set_usb_port_removable` (hub.c) and `usb_acpi_get_connect_type` (usb-acpi.c, which doesn't expose Type-A vs Type-C).
  - On this machine (read-only sysfs), a Microchip smart-hub dock marks its inner hubs and its 2.5 GbE adapter `fixed`.
- Rounds 9–12. Fixed:
  - unplugging one of two startup ports popped cards (elimination is now decided once);
  - a medium during the window after the port's card had faded showed nothing;
  - the inventory depended on the card module;
  - `Change::Plugged` was unused;
  - the startup port card was rendered but never read;
  - attribution and power tests now run through the inventory, with shared `model/fixtures.rs`;
  - a medium going into a held-back reader behind a hub didn't show its card again (a medium now shows the card about any device);
  - `port_card` and `device_cards` replace a map whose device entries could be `None`; the tracker keeps `PortCards { port, devices }`;
  - elimination at startup is carried by `Plug::AtStartup { sole }`, not a field synced by hand;
  - the view sets a revealer's transition type and duration together (`set_slide_in`, `set_fade_out`).
- Mutants caught:
  - elimination off;
  - startup cards not seeded;
  - no re-show on a medium;
  - built-in parts given held-back cards;
  - held-back cards on a USB-2-only port;
  - sysfs `fixed` ignored;
  - e2e step 8 with elimination off.
- Round 12 found nothing above low (docs only). fmt, clippy, 138 Cargo tests, e2e (43 checks) and `nix flake check` pass. Nothing committed; the new `model/inventory.rs`, `model/fixtures.rs` and `model/card/tests.rs` are marked intent-to-add.

## 2026-12-01 20:39 UTC

- User decision: no guessing without evidence. Elimination at startup is removed (`Plug::AtStartup` has no `sole`). A device present at startup is placed only through the kernel's `connector` link, directly or through its root device; otherwise it and everything behind it stay unplaced. DECISIONS: "A device present at startup is placed only through evidence", replacing the startup placement of the previous entry.
- Tests now assert unplaced or no card without a link, and placement or cards with one. e2e step 8 gives the fixture hub a `connector` link, and fails with the link removed.
- README limit: without the link, a dock already plugged in at login gets no cards for later devices.

## 2026-12-01 20:47 UTC

- Merged the per-device cards work onto main after the config-file commit (6b4af21). Code merged cleanly; DECISIONS, SESSION_LOG, HANDOFF, RUNBOOK and the e2e script conflicted only where both branches appended, kept both. 151 Cargo tests, e2e 46 checks, `nix flake check` pass.

## 2026-12-01 22:36 UTC

- Migrated the popup's view from GTK 4 to iced 0.14 on iced_exwlshell 0.21.4, iced from a fork via `[patch.crates-io]` (DECISIONS: "The popup's view is iced on iced_exwlshell", replacing the GTK view, the fade-out and the GTK 4.24 blur requirement). Uncommitted.
- New: `model/stack.rs` (slide-in, slide-out, 150 ms close-up, pure and tested), `view/` (`EdgeSurfaces`, `Slide`, `probe`, `startup`), `watch.rs` (udev and report-directory streams, tested), `Monitors::edges`, `Backdrop::choose`. Startup exits with status 2 without a GPU driver, a font or a watchable report directory. cablegram prefers the low-power GPU.
- GTK removed from code, Cargo, Nix (closure 1005 MB / 286 paths to 100 MB / 32), the release workflow (now ubuntu-22.04 and -arm), README and RUNBOOK.
- e2e adapted (renderer env, slide-out instead of fade) and extended to 51 checks; `scripts/gpu-translucency-check.sh` added and shown to fail on crates.io iced_wgpu 0.14.0. New tests and checks mutation-checked. Four review rounds.

## 2026-12-02 00:27 UTC

- The migration was committed (b2c40dc). After it, on main:
  - API cleanup (user request: no helpers shaped for one caller): removed `Monitors::connected_but_none_chosen`, `Monitors::edges`, `Sides::unplaced`, `Source::first_reading` and `Backdrop::choose`; callers use `Monitors::includes`, `Sides::side`, `Source::observe` plus `Source::firmware_positions`, and one match on the probe's blur answer.
  - Startup: `main.rs` opens the Wayland connection and maps wayland-client's `ConnectError`: no libwayland-client exits with status 2 and says what to install; no compositor stays status 1. Two new e2e checks (53 in all); README says to run a source build inside `nix develop` on NixOS.
  - The e2e draws cards in Fira Sans from the dev shell (`CABLEGRAM_E2E_CARD_FONTS`) and checks it; `docs/cards.png` comes from that run (RUNBOOK, "README screenshot").
- The helper fails every UCSI query with EIO on this laptop since 02:00; the kernel's own `GET_CONNECTOR_STATUS` fails too. Not diagnosed; HANDOFF next action 2.
- Version set to 0.2.0 for the next release (uncommitted). 163 Cargo tests pass.
