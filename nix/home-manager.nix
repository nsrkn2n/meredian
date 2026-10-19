# home-manager module for Meredian.
#
# `services.meredian.enable = true;` installs the package, writes
# `~/.config/meredian/config.toml` from `settings`, and runs `meredian run`
# as a systemd user service mirroring `packaging/meredian.service`:
#
#   * `Type=notify` + `WatchdogSec=30s` — the daemon sends READY=1 after
#     hydration and pings the watchdog from its own tick.
#   * `ExecCondition=… check-session` — outside a graphical session the unit
#     is skipped cleanly (exit 1 is a skip, not a failure, per
#     systemd.service(5)).
#   * `ExecStopPost=… reset --quiet` — the CTM is restored to identity when
#     the service stops, so a dead session never leaves a warm screen.
#   * `PartOf=` / `WantedBy=graphical-session.target` — follows the session.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.meredian;
  tomlFormat = pkgs.formats.toml { };
in
{
  options.services.meredian = {
    enable = lib.mkEnableOption "Meredian, the night-light daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix { }";
      description = "The Meredian package to run.";
    };

    settings = lib.mkOption {
      type = tomlFormat.type;
      default = { };
      example = lib.literalExpression ''
        {
          schedule.mode = "auto";
          tint.temperature = 4000;
        }
      '';
      description = ''
        Written to {file}`~/.config/meredian/config.toml` (TOML). The full
        schema is in the project README; an empty set writes no file and the
        daemon's own defaults apply — a solar schedule via GeoClue2 and the
        default warm tint.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    # HM must *apply* the unit change at switch time and start the unit
    # against the target it is wanted by, otherwise the symlinks only happen
    # to appear and the service stays dormant for the whole session.
    systemd.user.startServices = "sd-switch";

    xdg.configFile."meredian/config.toml" = lib.mkIf (cfg.settings != { }) {
      source = tomlFormat.generate "meredian-config.toml" cfg.settings;
    };

    systemd.user.services.meredian = {
      Unit = {
        Description = "Meredian night-light daemon";
        PartOf = [ "graphical-session.target" ];
        StartLimitIntervalSec = "60s";
        StartLimitBurst = 5;
      };

      Service = {
        Type = "notify";
        NotifyAccess = "main";
        WatchdogSec = "30s";
        ExecStart = "/bin/sh -c 'i=0; while [ $i -lt 60 ]; do v=$(/run/current-system/sw/bin/systemctl --user show-environment 2>/dev/null | /run/current-system/sw/bin/sed -n \"s/^NIRI_SOCKET=//p\"); [ -n \"$v\" ] && break; i=$((i+1)); /run/current-system/sw/bin/sleep 1; done; [ -n \"$v\" ] || exit 1; export NIRI_SOCKET=\"$v\"; j=0; while [ $j -lt 60 ]; do ${config.home.profileDirectory}/bin/meredian probe >/dev/null 2>&1 && break; j=$((j+1)); /run/current-system/sw/bin/sleep 1; done; ${config.home.profileDirectory}/bin/meredian probe >/dev/null 2>&1 || exit 1; exec ${config.home.profileDirectory}/bin/meredian run'";
        # `check-session` exits 1 when there is no session; under
        # ExecCondition that is a clean skip, not a failure.
        ExecCondition = "${config.home.profileDirectory}/bin/meredian check-session";
        ExecStopPost = "${config.home.profileDirectory}/bin/meredian reset --quiet";
        Restart = "on-failure";
        RestartSec = "2s";
        # Exit 5 is the refusal to run nested; restarting would only loop.
        RestartPreventExitStatus = 5;
      };

      Install = {
        WantedBy = [ "graphical-session.target" ];
      };
    };
  };
}
