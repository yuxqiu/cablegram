# `nix flake check`: build both packages (which runs their Cargo tests) and
# evaluate both modules, asserting on the generated service.
{ self, pkgs, lib, nixpkgs }:
let
  system = pkgs.stdenv.hostPlatform.system;

  nixos = nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      self.nixosModules.default
      {
        services.cablegram-powerd.enable = true;
        boot.loader.grub.enable = false;
        fileSystems."/" = { device = "/dev/null"; fsType = "ext4"; };
        system.stateVersion = "25.11";
      }
    ];
  };
  powerdUnit = nixos.config.systemd.units."cablegram-powerd.service".unit;

  # Home Manager isn't an input; its `systemd.user.services` option is
  # stubbed so the module's own logic is what gets checked.
  home = lib.evalModules {
    specialArgs = { inherit pkgs; };
    modules = [
      self.homeManagerModules.default
      { options.systemd.user.services = lib.mkOption { type = lib.types.attrsOf lib.types.anything; }; }
      { services.cablegram = { enable = true; sides = { port0 = "right"; port1 = "left"; }; }; }
    ];
  };
  popupService = home.config.systemd.user.services.cablegram;
in
{
  inherit (self.packages.${system}) cablegram-powerd cablegram;

  nixos-module = pkgs.runCommand "cablegram-powerd-nixos-module" { } ''
    unit=${powerdUnit}/cablegram-powerd.service
    grep -q '^ExecStart=${lib.getExe self.packages.${system}.cablegram-powerd}$' "$unit"
    grep -q '^RuntimeDirectory=cablegram$' "$unit"
    grep -q '^RuntimeDirectoryMode=0755$' "$unit"
    grep -q '^Requires=sys-kernel-debug.mount$' "$unit"
    grep -q '^RestartPreventExitStatus=2$' "$unit"
    grep -q '^CapabilityBoundingSet=$' "$unit"
    touch $out
  '';

  home-manager-module =
    let
      expected = lib.escapeShellArgs [
        (lib.getExe self.packages.${system}.cablegram) "--side" "port0=right" "--side" "port1=left"
      ];
    in assert popupService.Service.ExecStart == expected;
    assert popupService.Install.WantedBy == [ "graphical-session.target" ];
    pkgs.runCommand "cablegram-home-manager-module" { } "touch $out";
}
