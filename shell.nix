# Development shell: everything the packages build with (Rust toolchain,
# pkg-config, libudev, GTK 4, gtk4-layer-shell), plus clippy and rustfmt.
{ pkgs ? import <nixpkgs> { } }:
pkgs.mkShell {
  inputsFrom = builtins.attrValues (import ./nix/packages.nix { inherit pkgs; });
  nativeBuildInputs = [ pkgs.clippy pkgs.rustfmt ];
}
