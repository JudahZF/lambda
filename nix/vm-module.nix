# The Windows plug-in VM (plans/2026-11-06-windows-plugin-vm.html, phase V3):
# services.lambda-engine.pluginVm. nixos-module.nix imports it.
#
# - lambda-vm-install.service: the first, unattended install of the user's Windows ISO.
# - lambda-vm.service: the port servers and QEMU in one unit, outside the engine's unit, so an
#   engine restart does not reboot Windows. systemd restarts it, at most 5 times in 10 minutes.
# - lambda-vm-recover.path: the operator's VmRestart or VmReset of a stopped VM. The engine
#   writes /run/lambda-vm/recover; this root-owned unit clears the start limit and starts the VM.
#
# Differences from the plan, both simpler: the VM unit's start script pins the vCPUs (QMP
# thread IDs, then taskset and chrt), not the engine; guest RAM is a hugetlb memfd, so no
# hugetlbfs mount is needed.
{ packagesFor }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  engine = config.services.lambda-engine;
  cfg = engine.pluginVm;
  inherit (lib) mkOption types;
  run = "/run/lambda-vm";
  state = "${engine.dataDir}/vm";
  helpers = (packagesFor pkgs.stdenv.hostPlatform.system).plugin-helpers;
  image = pkgs.callPackage ./vm-image.nix { pluginHelpers = helpers; };
  ports = lib.length cfg.vcpuCores - cfg.windowsVcpus;
  scripts = pkgs.runCommand "lambda-vm-scripts" { } ''
    mkdir -p $out
    cp -r ${./lambda-vm}/. $out/
    chmod +x $out/start.sh $out/install.sh
    patchShebangs $out
  '';
  environment = {
    LAMBDA_VM_RUN = run;
    LAMBDA_VM_STATE = state;
    LAMBDA_VM_OVMF = "${pkgs.OVMF.fd}/FV";
    LAMBDA_VM_IMAGE = "${image}";
    LAMBDA_VM_SERVER = "${helpers}/libexec/lambda/sp-ivshmem-server";
    LAMBDA_VM_PORTS = toString ports;
    # sp_shared_memory_os::port_region_bytes() and VM_PORT_FIRST_PCI_DEVICE.
    LAMBDA_VM_REGION_BYTES = "2097152";
    LAMBDA_VM_FIRST_PCI_DEVICE = "16";
    LAMBDA_VM_VCPU_CORES = lib.concatMapStringsSep " " toString cfg.vcpuCores;
    LAMBDA_VM_WINDOWS_VCPUS = toString cfg.windowsVcpus;
    LAMBDA_VM_HOUSE_CORES = cfg.houseCores;
    LAMBDA_VM_FIFO = toString cfg.priority;
    LAMBDA_VM_MEMORY_GIB = toString cfg.memoryGiB;
    LAMBDA_VM_DISK_GIB = toString cfg.diskGiB;
    LAMBDA_VM_USB_PORTS = lib.concatStringsSep " " cfg.licenceKeyPorts;
  }
  // lib.optionalAttrs cfg.hugepages { LAMBDA_VM_HUGEPAGES = "1"; }
  // lib.optionalAttrs (cfg.iso != null) { LAMBDA_VM_ISO = cfg.iso; }
  // lib.optionalAttrs (cfg.serial != null) {
    LAMBDA_VM_SMBIOS = "manufacturer=Quanta Systems,product=Lambda,serial=${cfg.serial}";
  }
  // lib.optionalAttrs (cfg.uuid != null) { LAMBDA_VM_UUID = cfg.uuid; };
  tools = [
    pkgs.qemu_kvm
    pkgs.util-linux
    pkgs.python3
    pkgs.e2fsprogs
    pkgs.coreutils
    pkgs.gnugrep
  ];
in
{
  options.services.lambda-engine.pluginVm = {
    enable = lib.mkEnableOption "the Windows plug-in VM: Windows VST3 plug-ins that Wine cannot run, such as iLok ones";

    iso = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "/var/lib/lambda/windows.iso";
      description = ''
        The Windows ISO for the first install, as a path on the appliance (not in the Nix store).
        The user supplies it and its licence. The install runs once, when the image is missing.
      '';
    };

    vcpuCores = mkOption {
      type = types.listOf types.ints.unsigned;
      default = [ ];
      example = [
        10
        11
        12
        13
        14
        15
      ];
      description = ''
        The host core of each vCPU, in vCPU order. The first `windowsVcpus` run Windows, the
        editors and the agent. Each later one is a real-time vCPU with one VM port: one VM rack.
        Isolate the real-time ones (`kernel.isolcpus`).
      '';
    };

    windowsVcpus = mkOption {
      type = types.ints.positive;
      default = 1;
      description = "The vCPUs for Windows itself. Windows reserves the highest-numbered vCPUs for soft real-time, so these come first.";
    };

    houseCores = mkOption {
      type = types.str;
      default = "0-1";
      description = "The host cores for QEMU's own threads (the emulator and I/O).";
    };

    priority = mkOption {
      type = types.ints.between 1 95;
      default = 95;
      description = "SCHED_FIFO priority of the real-time vCPUs. The unit's limit is 95.";
    };

    memoryGiB = mkOption {
      type = types.ints.positive;
      default = 8;
      description = "Guest RAM.";
    };

    hugepages = mkOption {
      type = types.bool;
      default = true;
      description = "Reserve the guest RAM as 1 GiB pages at boot (`hugepages=` on the kernel command line).";
    };

    diskGiB = mkOption {
      type = types.ints.positive;
      default = 64;
      description = "The size of C: (thin: it grows as plug-ins are installed).";
    };

    licenceKeyPorts = mkOption {
      type = types.listOf (types.strMatching "[0-9]+-[0-9]+");
      default = [ ];
      example = [ "1-4" ];
      description = ''
        The host USB ports (`BUS-PORT`, as in `/sys/bus/usb/devices`) that pass to the guest:
        the iLok port, and other licence keys. Only these ports pass through.
      '';
    };

    serial = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The SMBIOS serial of the VM: keep it fixed, as machine-bound licences need it.";
    };

    uuid = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "The SMBIOS UUID of the VM: keep it fixed, as machine-bound licences need it.";
    };
  };

  config = lib.mkIf (engine.enable && cfg.enable) {
    assertions = [
      {
        assertion = ports >= 1 && ports <= 8;
        message = "services.lambda-engine.pluginVm: 1 to 8 real-time vCPUs (vcpuCores after windowsVcpus).";
      }
      {
        assertion = cfg.priority <= config.programs.superposition.realtimePriority;
        message = "services.lambda-engine.pluginVm.priority is above the real-time limit.";
      }
    ];

    boot.kernelParams = [
      "kvm_amd.avic=1"
    ]
    ++ lib.optionals cfg.hugepages [
      "hugepagesz=1G"
      "hugepages=${toString cfg.memoryGiB}"
    ];

    users.users.lambda.extraGroups = [ "kvm" ];

    # Only the licence key ports, by bus and port: device numbers change, ports do not.
    services.udev.extraRules = lib.concatMapStrings (port: ''
      ACTION=="add", SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", KERNEL=="${port}", OWNER="lambda", MODE="0600"
    '') cfg.licenceKeyPorts;

    # A tmpfiles directory, not a RuntimeDirectory: request files survive a stop and a restart.
    systemd.tmpfiles.settings."10-lambda-vm" = {
      ${run}.d = {
        user = "lambda";
        group = "lambda";
        mode = "0750";
      };
      ${state}.d = {
        user = "lambda";
        group = "lambda";
        mode = "0700";
      };
    };

    systemd.services.lambda-vm-install = {
      description = "Lambda Windows VM: first install";
      after = [ "systemd-tmpfiles-setup.service" ];
      unitConfig = {
        ConditionPathExists = [ "!${state}/base.qcow2" ];
        RequiresMountsFor = [ engine.dataDir ];
      };
      path = tools ++ [
        pkgs.mtools
        pkgs.dosfstools
      ];
      inherit environment;
      serviceConfig = {
        Type = "oneshot";
        User = "lambda";
        Group = "lambda";
        ExecStart = "${scripts}/install.sh";
        TimeoutStartSec = "3h";
        ProtectSystem = "strict";
        ReadWritePaths = [ state ];
        PrivateTmp = true;
      };
    };

    systemd.services.lambda-vm = {
      description = "Lambda Windows VM: port servers and QEMU";
      wantedBy = [ "multi-user.target" ];
      wants = lib.optional (cfg.iso != null) "lambda-vm-install.service";
      after = [
        "systemd-tmpfiles-setup.service"
        "lambda-vm-install.service"
      ];
      # A NixOS switch must not restart Windows during a show.
      restartIfChanged = false;
      unitConfig = {
        ConditionPathExists = [ "${state}/base.qcow2" ];
        RequiresMountsFor = [ engine.dataDir ];
        StartLimitBurst = 5;
        StartLimitIntervalSec = "10min";
      };
      path = tools;
      inherit environment;
      serviceConfig = {
        User = "lambda";
        Group = "lambda";
        ExecStart = "${scripts}/start.sh";
        Restart = "always";
        RestartSec = "2s";
        LimitRTPRIO = config.programs.superposition.realtimePriority;
        LimitMEMLOCK = "infinity";
        TimeoutStopSec = "90s";
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [
          run
          state
        ];
        PrivateTmp = true;
        UMask = "0077";
      };
    };

    systemd.paths.lambda-vm-recover = {
      wantedBy = [ "multi-user.target" ];
      pathConfig.PathExists = "${run}/recover";
    };
    systemd.services.lambda-vm-recover = {
      description = "Lambda Windows VM: recovery on operator request";
      serviceConfig.Type = "oneshot";
      script = ''
        rm -f ${run}/recover
        ${config.systemd.package}/bin/systemctl reset-failed lambda-vm.service
        ${config.systemd.package}/bin/systemctl start lambda-vm.service
      '';
    };

    systemd.services.lambda-engine = {
      environment = {
        LAMBDA_VM_RUN = run;
        LAMBDA_VM_PORTS = toString ports;
        LAMBDA_VM_WINDOWS_VCPUS = toString cfg.windowsVcpus;
        LAMBDA_VM_IMAGE_ID = image.imageId;
      };
      serviceConfig.ReadWritePaths = [ run ];
    };
  };
}
