# GUI toolkit: iced on iced_exwlshell

The popup draws its cards with iced 0.14 on iced_exwlshell 0.21.4. The
decision, with the closure sizes, the surface-format fix, the startup checks
and the rejected alternatives, is in `docs/DECISIONS.md` ("The popup's view
is iced on iced_exwlshell"). This page holds the measurements and findings
that don't fit there, and what is still open.

## How a card leaves: slide-out

`ext-background-effect-v1` has only `set_blur_region`: a region is blurred
or not, with no strength or opacity (`ext-background-effect-v1.xml`,
wayland-protocols 0.32). So a blur region can't fade with its card. Measured
in nested niri over a checkerboard, with "sharpness" the mean difference
between neighbouring pixels in the card's area (the checkerboard alone is
about 23.5; blur lowers it):

| Exit (unplug at 0 ms) | Blur region | Sharpness before / +120 ms / +240 ms |
|---|---|---|
| Fade keeping the blur | full-size region until the card has gone | 11.3 / 7.9 / 3.3: a blurred rectangle outlives the card |
| Fade dropping the blur | empty from the first fade frame | 11.3 / 15.4 / 22.1: the card turns see-through as it starts to leave |
| **Slide-out** | moves out with the card, clipped at the surface edge | 11.3 / 12.0 / 23.5: card and blur stay together until gone |

Hence the slide-out (DECISIONS, "Exit").

## Distribution

How each kind of user gets cablegram and its GPU driver is in DECISIONS
("Distribution") and the README. The findings behind it:

- **Why the Nix package can't use a distribution's driver by itself.** wgpu
  loads `libvulkan.so.1`, `libEGL.so.1` and `libwayland-egl.so.1` with
  `dlopen`; the package's rpath points at Nix's loaders, which do read the
  distribution's ICD and EGL vendor files. But the drivers those files name,
  and their own dependencies, are then loaded by Nix's dynamic loader, which
  ignores `/etc/ld.so.cache` (nixpkgs' `dont-use-system-ld-so-cache.patch`)
  and has no `/usr/lib` default. In an Ubuntu 22.04 userland the Nix build
  found no adapter.
- **Without fonts, iced draws no text.** In an Ubuntu userland with no
  fonts the cards came out empty, with no error; with only DejaVu installed
  the semibold headline came out in DejaVu Serif. Hence the startup font
  check.
- **A glibc 2.35 build works there.** cablegram links libudev,
  libxkbcommon and libfontconfig (besides libgcc_s, libm and libc), and
  loads libwayland and the GPU loaders at run time. A glibc 2.35 build of
  the iced prototype, in the Ubuntu 22.04 userland, drew the card
  translucent with llvmpipe; the release build hasn't been run there.

## Risks

- **The fork** stays until an iced release with the fix and an
  iced_exwlshell release on it both exist; neither has a date. It is one
  commit on the 0.14.0 tag, so a dependency requiring a newer 0.14.x of the
  forked crates means a rebase.
- **iced_exwlshell churns.** Renamed from iced_layershell at 0.20, one
  maintainer organisation (waycrate), and its README says it works around
  missing iced hooks. It is pinned with `=`.
- **GPU dependence.** No usable driver means no cards. The first frame comes
  60–210 ms after a surface opens (software and GPU); the slide starts at
  that frame, so the whole slide shows. With several monitors the first
  surface on a side to draw starts it, so a slower one may join partway.
  GPU memory per surface isn't measured.
- **Redraw cost.** After every message iced_exwlshell redraws every surface
  (`Scope::All`), so one card's animation redraws every edge on every
  monitor. Narrowing it with the daemon's `redraw_scope` isn't tried.
- **Tests run on the software renderer.** The headless e2e sets
  `WGPU_BACKEND=gl LIBGL_ALWAYS_SOFTWARE=1`, which can't show the format
  bug; `scripts/gpu-translucency-check.sh` covers that on a real GPU.

## Unresolved

- Home Manager's GPU module on a real non-NixOS system with cablegram: not
  run (its source was read).
- Ubuntu 22.04's software Vulkan (lavapipe, Mesa 23.2) drew a nearly opaque
  fill with `Bgra8Unorm`; the cause isn't traced [unverified]. GPU drivers
  present through dmabuf, not that path, and newer lavapipe blends
  correctly.
- The release workflow on ubuntu-22.04 runners hasn't run yet.
