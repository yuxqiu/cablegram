# `nix flake check`: build both packages, run every crate's tests, Clippy and
# rustdoc on the whole workspace with warnings denied, rustfmt, and both
# modules, asserting on the generated services. This is what CI runs.
{
  self,
  pkgs,
  lib,
  nixpkgs,
}:
let
  system = pkgs.stdenv.hostPlatform.system;

  nixos = nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [
      self.nixosModules.default
      {
        services.cablegram-powerd.enable = true;
        boot.loader.grub.enable = false;
        fileSystems."/" = {
          device = "/dev/null";
          fsType = "ext4";
        };
        # Required by NixOS but irrelevant to an unbooted check system.
        system.stateVersion = lib.trivial.release;
      }
    ];
  };
  powerdUnit = nixos.config.systemd.units."cablegram-powerd.service".unit;

  # Home Manager isn't an input; its `systemd.user.services` and
  # `assertions` options are stubbed so the module's own logic is what gets
  # checked.
  popupConfig =
    settings:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        self.homeManagerModules.default
        {
          options.systemd.user.services = lib.mkOption { type = lib.types.attrsOf lib.types.anything; };
          options.assertions = lib.mkOption { type = lib.types.listOf lib.types.anything; };
        }
        {
          services.cablegram = {
            enable = true;
          }
          // settings;
        }
      ];
    }).config;
  popupService = settings: (popupConfig settings).systemd.user.services.cablegram;
  failedAssertions =
    settings: builtins.filter (check: !check.assertion) (popupConfig settings).assertions;
  sides = {
    port0 = "right";
    port1 = "left";
  };
  plainService = popupService { inherit sides; };
  blurredService = popupService {
    inherit sides;
    blur = {
      enable = true;
      opacity = 0.65;
    };
  };
  blurredDefaultService = popupService {
    inherit sides;
    blur.enable = true;
  };
  laptopOnlyService = popupService {
    inherit sides;
    monitors = [ "eDP-1" ];
  };

  # Workspace-wide checks reuse the cablegram package's sources, vendored
  # crates and build inputs, and replace its build with one command.
  workspaceCheck =
    name: nativeBuildInputs: command:
    self.packages.${system}.cablegram.overrideAttrs (old: {
      pname = "cablegram-${name}";
      nativeBuildInputs = old.nativeBuildInputs ++ nativeBuildInputs;
      buildPhase = command;
      doCheck = false;
      installPhase = "touch $out";
    });
in
{
  inherit (self.packages.${system}) cablegram-powerd cablegram;

  # The package builds test only their own crate; this covers the library
  # crates (`ucsi`, `cablegram-report`) too.
  test = workspaceCheck "test" [ ] "cargo test --offline --locked --workspace";

  clippy = workspaceCheck "clippy" [
    pkgs.clippy
  ] "cargo clippy --offline --locked --workspace --all-targets -- --deny warnings";

  # A doc link to a removed item fails.
  doc =
    workspaceCheck "doc" [ ]
      "RUSTDOCFLAGS='--deny warnings' cargo doc --offline --locked --workspace --no-deps --document-private-items";

  fmt =
    pkgs.runCommand "cablegram-fmt"
      {
        nativeBuildInputs = [
          pkgs.cargo
          pkgs.rustfmt
          pkgs.nixfmt
        ];
      }
      ''
        cd ${self}
        cargo fmt --all --check
        nixfmt --check flake.nix nix/*.nix
        touch $out
      '';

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
      expected =
        extra:
        lib.escapeShellArgs (
          [
            (lib.getExe self.packages.${system}.cablegram)
            "--side"
            "port0=right"
            "--side"
            "port1=left"
          ]
          ++ extra
        );
    in
    assert plainService.Service.ExecStart == expected [ ];
    assert
      blurredService.Service.ExecStart == expected [
        "--blur"
        "--blur-opacity"
        "0.650000"
      ];
    assert blurredDefaultService.Service.ExecStart == expected [ "--blur" ];
    assert failedAssertions { blur.enable = true; } == [ ];
    assert failedAssertions { blur.opacity = 0.6; } != [ ];
    assert
      laptopOnlyService.Service.ExecStart == expected [
        "--monitor"
        "eDP-1"
      ];
    assert plainService.Install.WantedBy == [ "graphical-session.target" ];
    assert plainService.Service.RestartPreventExitStatus == 2;
    pkgs.runCommand "cablegram-home-manager-module" { } "touch $out";
}
