# Runs cablegram-powerd as root. It needs root because the only way to read the
# charger's power profiles on firmware that hides them is the kernel's UCSI
# debugfs interface (docs/DECISIONS.md).
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.cablegram-powerd;
in
{
  options.services.cablegram-powerd = {
    enable = lib.mkEnableOption "cablegram-powerd, which publishes USB-C power contracts for cablegram";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.cablegram-powerd;
      defaultText = lib.literalExpression "cablegram.packages.\${system}.cablegram-powerd";
      description = "The cablegram-powerd package.";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.services.cablegram-powerd = {
      description = "Publish USB-C power contracts read from UCSI firmware";
      wantedBy = [ "multi-user.target" ];
      requires = [ "sys-kernel-debug.mount" ];
      after = [ "sys-kernel-debug.mount" ];
      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        # cablegram-powerd writes /run/cablegram/<port>.json; cablegram, running
        # as the user, reads it. systemd removes the directory on stop, which
        # cablegram takes as "helper not running".
        RuntimeDirectory = "cablegram";
        RuntimeDirectoryMode = "0755";
        Restart = "on-failure";
        # Waits out systemd's default start limit (5 starts in 10 s), so a
        # failing helper keeps retrying instead of giving up…
        RestartSec = "5s";
        # …except when it can't run on this machine at all (no debugfs
        # access, e.g. under kernel lockdown): cablegram-powerd's EXIT_CANNOT_RUN.
        RestartPreventExitStatus = 2;

        # It writes only to debugfs (under /sys) and its runtime directory,
        # and talks only to udev over netlink. It needs root's uid but no
        # capabilities: the UCSI debugfs files are root-owned, mode 0200 and
        # 0400 (drivers/usb/typec/ucsi/debugfs.c), and the debugfs root is
        # 0700. ProtectKernelTunables would make /sys read-only, so it is off.
        CapabilityBoundingSet = "";
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectClock = true;
        RestrictNamespaces = true;
        SystemCallFilter = [ "@system-service" ];
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        NoNewPrivileges = true;
        RestrictAddressFamilies = [
          "AF_UNIX"
          "AF_NETLINK"
        ];
        IPAddressDeny = "any";
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        RestrictRealtime = true;
        SystemCallArchitectures = "native";
      };
    };
  };
}
