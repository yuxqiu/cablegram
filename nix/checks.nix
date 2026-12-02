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

  # Home Manager isn't an input; its `systemd.user.services` and `xdg`
  # options are stubbed so the module's own logic is what gets checked.
  popupConfig =
    settings:
    (lib.evalModules {
      specialArgs = { inherit pkgs; };
      modules = [
        self.homeManagerModules.default
        {
          options.systemd.user.services = lib.mkOption { type = lib.types.attrsOf lib.types.anything; };
          options.xdg.configFile = lib.mkOption { type = lib.types.attrsOf lib.types.anything; };
          options.xdg.configHome = lib.mkOption { type = lib.types.str; };
        }
        {
          xdg.configHome = "/home/user/.config";
          services.cablegram = {
            enable = true;
          }
          // settings;
        }
      ];
    }).config;
  popupService = settings: (popupConfig settings).systemd.user.services.cablegram;
  popupConfigFile = settings: (popupConfig settings).xdg.configFile."cablegram/config.toml".source;
  sides = {
    port0 = "right";
    port1 = "left";
  };
  # The file this gives is the fixture cablegram's own tests read
  # (`settings::tests::the_home_manager_config_file_parses`).
  everything = {
    inherit sides;
    monitors = [ "eDP-1" ];
    blur = true;
    opacity = 0.65;
  };
  # The TOML each case's config file must hold: only the options that are
  # set. Both go through the same TOML writer before they are compared, so
  # only the data counts.
  expectedConfigs = [
    {
      settings = { };
      expected = "";
    }
    {
      settings = { inherit sides; };
      expected = ''
        [sides]
        port0 = "right"
        port1 = "left"
      '';
    }
    {
      settings.opacity = 0.5;
      expected = "opacity = 0.5";
    }
    {
      settings = everything;
      expected = builtins.readFile ../crates/cablegram/tests/home-manager-config.toml;
    }
  ];

  # Workspace-wide checks reuse the cablegram package's sources, vendored
  # crates and build inputs, and replace its build with one command. There
  # is no binary to patch afterwards.
  workspaceCheck =
    name: nativeBuildInputs: command:
    self.packages.${system}.cablegram.overrideAttrs (old: {
      pname = "cablegram-${name}";
      nativeBuildInputs = old.nativeBuildInputs ++ nativeBuildInputs;
      buildPhase = command;
      doCheck = false;
      installPhase = "touch $out";
      postFixup = "";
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
      service = popupService everything;
    in
    assert
      service.Service.ExecStart == lib.escapeShellArgs [
        (lib.getExe self.packages.${system}.cablegram)
        "--config"
        "/home/user/.config/cablegram/config.toml"
      ];
    assert service.Unit.X-Restart-Triggers == [ "${popupConfigFile everything}" ];
    assert service.Install.WantedBy == [ "graphical-session.target" ];
    assert service.Service.RestartPreventExitStatus == 2;
    pkgs.runCommand "cablegram-home-manager-module" { } ''
      ${lib.concatMapStrings (
        case:
        let
          expected = (pkgs.formats.toml { }).generate "expected-config.toml" (
            builtins.fromTOML case.expected
          );
        in
        ''
          cmp ${popupConfigFile case.settings} ${expected}
        ''
      ) expectedConfigs}
      touch $out
    '';
}
