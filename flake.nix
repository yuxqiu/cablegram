{
  description = "Show USB-C link speed and charging power at the screen edge when something is plugged in";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (
        pkgs:
        import ./nix/packages.nix { inherit pkgs; }
        // {
          default = self.packages.${pkgs.stdenv.hostPlatform.system}.cablegram;
        }
      );

      # Everything the packages build with, the lints, and the tools
      # scripts/headless-e2e.sh needs.
      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = builtins.attrValues (import ./nix/packages.nix { inherit pkgs; });
          packages = [
            pkgs.clippy
            pkgs.rustfmt
            pkgs.sway
            pkgs.niri
            pkgs.grim
            pkgs.swaybg
            pkgs.bc
            (pkgs.python3.withPackages (ps: [ ps.pillow ]))
          ];
        };
      });

      nixosModules.default = import ./nix/nixos-module.nix { inherit self; };
      homeManagerModules.default = import ./nix/home-manager-module.nix { inherit self; };

      checks = forAllSystems (
        pkgs:
        import ./nix/checks.nix {
          inherit
            self
            pkgs
            lib
            nixpkgs
            ;
        }
      );

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
