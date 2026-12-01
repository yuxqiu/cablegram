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
      nativeBuildInputs ? [ ],
      buildInputs,
    }:
    pkgs.rustPlatform.buildRustPackage {
      inherit pname src buildInputs;
      version = (lib.importTOML ../Cargo.toml).workspace.package.version;
      cargoLock.lockFile = ../Cargo.lock;
      cargoBuildFlags = [
        "-p"
        pname
      ];
      cargoTestFlags = [
        "-p"
        pname
      ];
      nativeBuildInputs = [ pkgs.pkg-config ] ++ nativeBuildInputs;
      meta = {
        inherit description;
        license = lib.licenses.mit;
        platforms = lib.platforms.linux;
        mainProgram = pname;
      };
    };
in
{
  cablegram-powerd = workspaceCrate {
    pname = "cablegram-powerd";
    description = "Root helper that reads USB-PD charger profiles from UCSI firmware and publishes them under /run";
    buildInputs = [ pkgs.systemd ];
  };
  cablegram = workspaceCrate {
    pname = "cablegram";
    description = "Layer-shell card at the screen edge showing USB-C link speed and charging power on plug";
    nativeBuildInputs = [ pkgs.wrapGAppsHook4 ];
    buildInputs = [
      pkgs.systemd
      pkgs.gtk4
      pkgs.gtk4-layer-shell
    ];
  };
}
