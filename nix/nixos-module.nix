# The Lambda appliance: `lambda-engine serve` as a systemd service on NixOS, with a system JACK
# server, the hardware watchdog and SSH for maintenance.
#
# It imports Superposition's module and enables it, for the real-time limit (rtprio 95),
# `preempt=full threadirqs`, `ntsync`, the pinned Wine and Xvfb. Do not import Superposition's
# module a second time.
#
# The data directory can be on its own partition: declare a `fileSystems` entry for
# `services.lambda-engine.dataDir`. The service waits for that mount.
{ superpositionModule, packagesFor }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.lambda-engine;
  inherit (lib) mkOption types;
  # The installed binary uses the service data directory by default, also under `sudo`, which
  # clears LAMBDA_DATA_DIR. So `sudo lambda-engine pair` finds the running service.
  wrapped = pkgs.symlinkJoin {
    name = "lambda-engine-appliance";
    paths = [ cfg.package ];
    nativeBuildInputs = [ pkgs.makeWrapper ];
    postBuild = ''
      wrapProgram $out/bin/lambda-engine --set-default LAMBDA_DATA_DIR ${lib.escapeShellArg cfg.dataDir}
    '';
  };
  jackArgs = [
    "-R"
    "-P${toString cfg.jack.priority}"
    "-d${cfg.jack.driver}"
  ]
  ++ lib.optional (cfg.jack.driver == "alsa") "-d${cfg.jack.device}"
  ++ [
    "-r${toString cfg.jack.rate}"
    "-p${toString cfg.jack.quantum}"
  ]
  ++ lib.optional (cfg.jack.driver == "alsa") "-n${toString cfg.jack.periods}";
  nullOrParam = name: value: lib.optional (value != null) "${name}=${toString value}";
  roleArgs =
    let
      r = cfg.redundancy;
    in
    lib.optionals (r.role != null) (
      [
        "--role"
        r.role
      ]
      ++ lib.optionals (r.role != "standalone") [
        "--group"
        (toString r.group)
        "--peer"
        r.peer
      ]
    );
in
{
  imports = [
    superpositionModule
    (import ./vm-module.nix { inherit packagesFor; })
  ];

  options.services.lambda-engine = {
    enable = lib.mkEnableOption "the Lambda engine as a system service (the Lambda appliance)";

    package = mkOption {
      type = types.package;
      default = (packagesFor pkgs.stdenv.hostPlatform.system).lambda-engine;
      defaultText = lib.literalExpression "lambda.packages.\${system}.lambda-engine";
      description = "The `lambda-engine` build.";
    };

    web = mkOption {
      type = types.nullOr types.package;
      default = (packagesFor pkgs.stdenv.hostPlatform.system).lambda-web;
      defaultText = lib.literalExpression "lambda.packages.\${system}.lambda-web";
      description = ''
        The web client's files (`--web`). The engine serves them on its control port: open
        `https://HOST:PORT/` in a browser and accept the engine's certificate. Null serves none.
      '';
    };

    dataDir = mkOption {
      type = types.path;
      default = "/var/lib/lambda";
      description = ''
        The data directory: settings, shows, calibration, the TLS identity, client tokens and the
        local socket. The service user owns it, with mode 0700. To keep show data when the root
        partition is full, mount a partition here.
      '';
    };

    port = mkOption {
      type = types.port;
      default = 5190;
      description = "The TLS WebSocket control port.";
    };

    name = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The engine name that clients show. Null keeps the name in the settings.";
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      example = [
        "--tunnel-interface"
        "10.0.0.2/24"
      ];
      description = "More `lambda-engine serve` options, such as the Tunnel or AES67 interfaces.";
    };

    # Redundancy (product plan section 08, architecture section 8.8): two engines of one protected
    # group. The engine in control accepts edits; the other follows it. They change roles when the
    # Tunnel master switches the group. It needs the Tunnel clock.
    redundancy = {
      role = mkOption {
        type = types.nullOr (
          types.enum [
            "standalone"
            "main"
            "backup"
          ]
        );
        default = null;
        description = ''
          The engine's side of the protected group: `main` or `backup`, or `standalone`. Null keeps
          the role in the settings (standalone at first).
        '';
      };
      group = mkOption {
        type = types.nullOr (types.ints.between 1 65535);
        default = null;
        description = "The Tunnel protected group of the two engines. Both use the same group.";
      };
      peer = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "10.0.0.11:5190";
        description = ''
          The other engine's control address, for a main and for a backup. Pair each engine once
          with the other: `sudo -u lambda lambda-engine pair-peer --code CODE`, with a code from
          `sudo lambda-engine pair` on the other engine. `sudo lambda-engine hand-over`
          on the engine in control asks the Tunnel master to switch the group to the other one.
        '';
      };
    };

    # Plug-in racks (product plan section 04): Superposition's workers on their own cores.
    # Install plug-ins over SSH or at the console: native VST3 bundles in
    # <dataDir>/.vst3, Windows ones with their installers in the Wine prefix
    # <dataDir>/plugins/wine. Restart the service after an install. No remote installer in v1.
    # The first start makes that prefix (about 250 MB), so give the data directory room for it.
    plugins = {
      cores = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "10-11";
        description = ''
          The CPU cores for plug-in worker processes (`--plugin-cores`); the DSP threads keep
          off them. Null keeps the cores in the plug-in settings; with none, racks are refused.
        '';
      };
      workers = mkOption {
        type = types.nullOr types.ints.positive;
        default = null;
        description = "The most plug-in worker processes for one show (`--plugin-workers`). Null keeps the setting (16 by default).";
      };
      qualify = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [
          "native:32:100"
          "windows:128:133"
        ];
        description = ''
          Qualification rows `PLATFORM:BLOCK:FLOOR_US` (`--qualify`). They replace the default
          table, which holds the P1 smoke values. Empty keeps the table in the settings.
        '';
      };
    };

    openFirewall = mkOption {
      type = types.bool;
      default = true;
      description = "Open the control port (TCP) and DNS-SD (UDP 5353).";
    };

    watchdogSec = mkOption {
      type = types.ints.positive;
      default = 20;
      description = ''
        systemd restarts the engine when its control loop stops for this time. A session start
        that measures a cost table holds the control loop for some seconds, so keep a margin.
      '';
    };

    jack = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Run a system JACK server for the engine. JACK owns the rate and the block size.";
      };
      driver = mkOption {
        type = types.enum [
          "alsa"
          "dummy"
        ];
        default = "alsa";
        description = "The JACK driver. `dummy` has no audio device; it is for tests.";
      };
      device = mkOption {
        type = types.str;
        default = "hw:0";
        description = "The ALSA device of the audio interface.";
      };
      rate = mkOption {
        type = types.enum [
          48000
          96000
        ];
        default = 48000;
        description = "The sample rate. A show that is not empty must have this rate.";
      };
      quantum = mkOption {
        type = types.ints.between 1 1024;
        default = 32;
        description = "Frames per JACK period: the engine block size. It is a system setting.";
      };
      periods = mkOption {
        type = types.ints.between 2 3;
        default = 2;
        description = "ALSA periods per buffer.";
      };
      priority = mkOption {
        type = types.ints.between 1 94;
        default = 90;
        description = ''
          SCHED_FIFO priority of the JACK process thread. The engine's DSP threads run one level
          below it, so it must be below the service limit (95).
        '';
      };
    };

    hardwareWatchdog = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = ''
          systemd drives the hardware watchdog, so the box reboots when the kernel or systemd
          hangs. Consumer boards have no BMC.
        '';
      };
      module = mkOption {
        type = types.str;
        default = "sp5100_tco";
        description = "The watchdog driver. `sp5100_tco` is the AMD chipset watchdog.";
      };
      timeout = mkOption {
        type = types.str;
        default = "30s";
        description = "`RuntimeWatchdogSec` of systemd.";
      };
    };

    # The kernel part of the BIOS and kernel profile (product plan section 06). Phase P0 fixes
    # the values on the chosen hardware; until then each one is off.
    kernel = {
      isolcpus = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "10-11";
        description = ''
          The `isolcpus=` value. Set it to the plug-in cores (`plugins.cores`): the supervisor
          pins its workers there, and the scheduler puts no unpinned thread there. Do not
          isolate DSP cores: the DSP threads and JACK are not pinned, so they cannot use them.
        '';
      };
      nohzFull = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "2-7";
        description = "The `nohz_full=` value: cores without the scheduler tick.";
      };
      amdPstate = mkOption {
        type = types.nullOr (
          types.enum [
            "active"
            "passive"
            "guided"
            "disable"
          ]
        );
        default = null;
        description = "The `amd_pstate=` mode.";
      };
      maxCState = mkOption {
        type = types.nullOr types.ints.unsigned;
        default = null;
        example = 1;
        description = "The `processor.max_cstate=` value: the deepest C-state.";
      };
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion =
          lib.elem cfg.redundancy.role [
            null
            "standalone"
          ]
          || cfg.redundancy.group != null;
        message = "services.lambda-engine.redundancy.group is needed for a main or a backup.";
      }
      {
        assertion =
          lib.elem cfg.redundancy.role [
            null
            "standalone"
          ]
          || cfg.redundancy.peer != null;
        message = "services.lambda-engine.redundancy.peer is needed for a main or a backup.";
      }
    ];

    # rtprio 95 (its default), preempt=full threadirqs, ntsync, the pinned Wine and Xvfb.
    programs.superposition.enable = true;

    boot.kernelParams =
      nullOrParam "isolcpus" cfg.kernel.isolcpus
      ++ nullOrParam "nohz_full" cfg.kernel.nohzFull
      ++ nullOrParam "amd_pstate" cfg.kernel.amdPstate
      ++ nullOrParam "processor.max_cstate" cfg.kernel.maxCState;

    boot.kernelModules = lib.optional cfg.hardwareWatchdog.enable cfg.hardwareWatchdog.module;
    systemd.settings.Manager = lib.mkIf cfg.hardwareWatchdog.enable {
      RuntimeWatchdogSec = cfg.hardwareWatchdog.timeout;
    };

    services.jack.jackd = lib.mkIf cfg.jack.enable {
      enable = true;
      extraOptions = jackArgs;
    };

    services.openssh.enable = lib.mkDefault true;

    networking.firewall = lib.mkIf cfg.openFirewall {
      allowedTCPPorts = [ cfg.port ];
      allowedUDPPorts = [ 5353 ];
    };

    users.users.lambda = {
      isSystemUser = true;
      group = "lambda";
      extraGroups = [ "audio" ] ++ lib.optional cfg.jack.enable "jackaudio";
      home = cfg.dataDir;
      description = "Lambda engine";
    };
    users.groups.lambda = { };

    systemd.tmpfiles.settings."10-lambda-engine".${cfg.dataDir}.d = {
      user = "lambda";
      group = "lambda";
      mode = "0700";
    };

    environment.systemPackages = [ wrapped ];

    systemd.services.lambda-engine = {
      description = "Lambda engine";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ] ++ lib.optional cfg.jack.enable "jack.service";
      after = [
        "network-online.target"
        "systemd-tmpfiles-setup.service"
      ]
      ++ lib.optional cfg.jack.enable "jack.service";
      unitConfig = {
        RequiresMountsFor = [ cfg.dataDir ];
        # An appliance has no operator to restart it: never stop trying.
        StartLimitIntervalSec = 0;
      };
      # Xvfb is the private display for plug-in windows and scans (Superposition).
      path = [ pkgs.xorg-server ];
      environment = {
        SUPERPOSITION_WINE = config.environment.sessionVariables.SUPERPOSITION_WINE;
        SUPERPOSITION_XVFB = "${pkgs.xorg-server}/bin/Xvfb";
        # The worker, scanner, window streamer and Wine bridge that the package ships.
        LAMBDA_PLUGIN_HELPERS = "${cfg.package}/libexec/lambda";
        # Native plug-ins: the service user's ~/.vst3 (in the data directory) and the system profile.
        VST3_PATH = "${cfg.dataDir}/.vst3:/run/current-system/sw/lib/vst3";
      }
      // lib.optionalAttrs cfg.jack.enable {
        JACK_PROMISCUOUS_SERVER = "jackaudio";
        # The client library must match the server.
        LD_LIBRARY_PATH = "${lib.getLib config.services.jack.jackd.package}/lib";
      };
      serviceConfig = {
        Type = "notify";
        NotifyAccess = "main";
        ExecStart = lib.escapeShellArgs (
          [
            "${wrapped}/bin/lambda-engine"
            "serve"
            "--data-dir"
            cfg.dataDir
            "--port"
            (toString cfg.port)
          ]
          ++ lib.optionals (cfg.name != null) [
            "--name"
            cfg.name
          ]
          ++ roleArgs
          ++ lib.optionals (cfg.plugins.cores != null) [
            "--plugin-cores"
            cfg.plugins.cores
          ]
          ++ lib.optionals (cfg.plugins.workers != null) [
            "--plugin-workers"
            (toString cfg.plugins.workers)
          ]
          ++ lib.concatMap (row: [
            "--qualify"
            row
          ]) cfg.plugins.qualify
          ++ lib.optionals (cfg.web != null) [
            "--web"
            "${cfg.web}"
          ]
          ++ cfg.extraArgs
        );
        User = "lambda";
        Group = "lambda";
        Restart = "on-failure";
        RestartSec = "2s";
        WatchdogSec = "${toString cfg.watchdogSec}s";
        # The first start measures a cost table.
        TimeoutStartSec = "5min";
        # Also the time from a watchdog SIGABRT to SIGKILL.
        TimeoutStopSec = "20s";
        LimitRTPRIO = config.programs.superposition.realtimePriority;
        LimitMEMLOCK = "infinity";
        # PTP for AES67 binds UDP 319 and 320.
        AmbientCapabilities = [ "CAP_NET_BIND_SERVICE" ];
        CapabilityBoundingSet = [ "CAP_NET_BIND_SERVICE" ];
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        ReadWritePaths = [ cfg.dataDir ];
        UMask = "0077";
      };
    };
  };
}
