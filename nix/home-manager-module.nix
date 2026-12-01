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
    blur = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Blur what is behind the cards, and draw them lighter to show it.
        Needs GTK 4.24 and a compositor with the ext-background-effect-v1
        protocol (niri 26.04, Hyprland 0.56, KDE Plasma 6.7 or newer; not
        Sway). Where the cards can't be blurred, cablegram logs why and draws
        them plain.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.user.services.cablegram = {
      Unit = {
        Description = "USB-C plug cards at the screen edge";
        PartOf = [ "graphical-session.target" ];
        After = [ "graphical-session.target" ];
      };
      Service = {
        ExecStart = lib.escapeShellArgs (
          [ (lib.getExe cfg.package) ] ++ sideArgs ++ lib.optional cfg.blur "--blur"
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
