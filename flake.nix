{
  description = "Show USB link speed and USB-C charging power at the screen edge when something is plugged in";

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
      devShells = forAllSystems (
        pkgs:
        let
          packages = import ./nix/packages.nix { inherit pkgs; };
        in
        {
          default = pkgs.mkShell {
            inputsFrom = builtins.attrValues packages;
            # What the packaged popup finds through its rpath.
            LD_LIBRARY_PATH = packages.cablegram.runtimeLibraries;
            # A directory of fonts with several families, for the e2e's
            # font checks.
            CABLEGRAM_E2E_FONTS = "${pkgs.dejavu_fonts}/share/fonts/truetype";
            # The font the e2e draws its cards in, so its screenshots don't
            # depend on the machine's fonts.
            CABLEGRAM_E2E_CARD_FONTS = "${pkgs.fira-sans}/share/fonts/opentype";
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
        }
      );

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
