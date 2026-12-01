# Runs cablegram in the user's graphical session.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.cablegram;
  sideArgs = lib.concatLists (
    lib.mapAttrsToList (port: side: [
      "--side"
      "${port}=${side}"
    ]) cfg.sides
  );
  monitorArgs = lib.concatMap (monitor: [
    "--monitor"
    monitor
  ]) cfg.monitors;
  blurArgs = lib.optionals cfg.blur.enable (
    [ "--blur" ]
    ++ lib.optionals (cfg.blur.opacity != null) [
      "--blur-opacity"
      (toString cfg.blur.opacity)
    ]
  );
in
{
  options.services.cablegram = {
    enable = lib.mkEnableOption "cablegram, a card at the screen edge when something is plugged into a USB-C port";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.cablegram;
      defaultText = lib.literalExpression "cablegram.packages.\${system}.cablegram";
      description = "The cablegram package.";
    };
    sides = lib.mkOption {
      type = lib.types.attrsOf (
        lib.types.enum [
          "left"
          "right"
        ]
      );
      default = { };
      example = {
        port0 = "left";
        port1 = "left";
      };
      description = ''
        Screen edge for each Type-C port's card, by its /sys/class/typec name.
        Overrides the firmware's physical_location, which is often placeholder
        data. cablegram refuses to start if a port has neither.
      '';
    };
    monitors = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "eDP-1" ];
      description = ''
        Monitors that show the cards, by connector name (as in your
        compositor's output list). Empty: every monitor, including one that
        is plugged in later.
      '';
    };
    blur = {
      enable = lib.mkEnableOption ''
        blur behind the cards. Needs GTK 4.24 and a compositor with the
        ext-background-effect-v1 protocol (niri 26.04, Hyprland 0.56, KDE
        Plasma 6.7 or newer; not Sway). Where the cards can't be blurred,
        cablegram logs why and draws them plain'';
      opacity = lib.mkOption {
        type = lib.types.nullOr (lib.types.numbers.between 0 1);
        default = null;
        example = 0.65;
        description = "How opaque a blurred card's fill is, from 0 (clear) to 1 (opaque). Unset: cablegram's default, 0.8.";
      };
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.blur.opacity == null || cfg.blur.enable;
        message = "services.cablegram.blur.opacity is set, but blur.enable is off.";
      }
    ];
    systemd.user.services.cablegram = {
      Unit = {
        Description = "USB-C plug cards at the screen edge";
        PartOf = [ "graphical-session.target" ];
        After = [ "graphical-session.target" ];
      };
      Service = {
        ExecStart = lib.escapeShellArgs (
          [ (lib.getExe cfg.package) ] ++ sideArgs ++ monitorArgs ++ blurArgs
        );
        Restart = "on-failure";
        # Waits out systemd's default start limit (5 starts in 10 s), so a
        # session that starts before the Type-C ports exist still gets the
        # popup once they do…
        RestartSec = "5s";
        # …except when restarting can't help (no layer-shell support, or a
        # port with no side): cablegram's EXIT_CANNOT_RUN.
        RestartPreventExitStatus = 2;
      };
      Install.WantedBy = [ "graphical-session.target" ];
    };
  };
}
