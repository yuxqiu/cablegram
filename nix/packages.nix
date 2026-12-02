# Both binaries come from the one Cargo workspace; each package builds and
# tests only its own crate (plus what it depends on).
{ pkgs }:
let
  lib = pkgs.lib;
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
    ];
  };
  workspaceCrate =
    {
      pname,
      description,
      buildInputs,
      postFixup ? "",
      passthru ? { },
    }:
    pkgs.rustPlatform.buildRustPackage {
      inherit
        pname
        src
        buildInputs
        postFixup
        passthru
        ;
      version = (lib.importTOML ../Cargo.toml).workspace.package.version;
      cargoLock = {
        lockFile = ../Cargo.lock;
        # The iced crates patched from git (`[patch.crates-io]` in
        # Cargo.toml) all come from this one checkout.
        outputHashes."iced_core-0.14.0" = "sha256-Br3hA0FTvZOvibtxgYb0rtP2W/Tp9ia8OYCu7U8Qg2w=";
      };
      cargoBuildFlags = [
        "-p"
        pname
      ];
      cargoTestFlags = [
        "-p"
        pname
      ];
      nativeBuildInputs = [ pkgs.pkg-config ];
      meta = {
        inherit description;
        license = lib.licenses.mit;
        platforms = lib.platforms.linux;
        mainProgram = pname;
      };
    };
  # wgpu loads the GPU driver's loader (Vulkan, or EGL through
  # libwayland-egl) and libwayland-client with dlopen at run time, so
  # linking doesn't record them. The drivers themselves come from the
  # system (NixOS `hardware.graphics`, or `targets.genericLinux.gpu` in
  # Home Manager).
  popupRuntimeLibraries = lib.makeLibraryPath [
    pkgs.wayland
    pkgs.vulkan-loader
    pkgs.libGL
  ];
in
{
  cablegram-powerd = workspaceCrate {
    pname = "cablegram-powerd";
    description = "Root helper that reads USB-PD charger profiles from UCSI firmware and publishes them under /run";
    buildInputs = [ pkgs.systemd ];
  };
  cablegram = workspaceCrate {
    pname = "cablegram";
    description = "Layer-shell card at the screen edge showing USB link speed and USB-C charging power on plug";
    buildInputs = [
      pkgs.systemdLibs
      pkgs.libxkbcommon
      pkgs.wayland
      pkgs.fontconfig
    ];
    postFixup = ''
      patchelf --add-rpath ${popupRuntimeLibraries} $out/bin/cablegram
    '';
    # For the dev shell, whose cargo-built binary has no such rpath.
    passthru.runtimeLibraries = popupRuntimeLibraries;
  };
}
