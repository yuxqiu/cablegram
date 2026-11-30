{
  description = "Show USB-C link speed and charging power at the screen edge when something is plugged in";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: import ./nix/packages.nix { inherit pkgs; } // {
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.cablegram;
      });

      devShells = forAllSystems (pkgs: { default = import ./shell.nix { inherit pkgs; }; });

      nixosModules.default = import ./nix/nixos-module.nix { inherit self; };
      homeManagerModules.default = import ./nix/home-manager-module.nix { inherit self; };

      checks = forAllSystems (pkgs: import ./nix/checks.nix { inherit self pkgs lib nixpkgs; });
    };
}
