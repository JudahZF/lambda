# Phase V0a boot entry for devbox (plan section 06, "devbox, V0 feasibility").
#
# Import this module from devbox's NixOS configuration. It adds one boot entry, "lambda-v0",
# and does not change the default entry, the audio server or the network. The first build
# compiles a PREEMPT_RT kernel.
#
# Core layout (SMT off): 0-2 housekeeping, desktop, IRQs and QEMU's own threads; 1-2 also
# carry the host probes. 3 is vCPU 0 (Windows). 4-5 are vCPUs 1-2, one VM port each.
# RT throttling stays on in this entry: the desktop shares cores 0-2.
{ lib, ... }:
let
  rtCores = "3-5";
in
{
  specialisation.lambda-v0.configuration = {
    system.nixos.tags = [ "lambda-v0" ];
    boot.kernelPatches = [
      {
        name = "lambda-v0-preempt-rt";
        patch = null;
        # Kernel 7.x has no PREEMPT_VOLUNTARY on x86; `option` keeps the overrides valid on
        # kernels with and without each symbol.
        structuredExtraConfig = with lib.kernel; {
          EXPERT = yes;
          PREEMPT_RT = yes;
          PREEMPT_VOLUNTARY = lib.mkForce (option no);
          PREEMPT = lib.mkForce (option no);
          # Intel GVT is not available with PREEMPT_RT (devbox has AMD graphics).
          DRM_I915_GVT = lib.mkForce (option no);
          DRM_I915_GVT_KVMGT = lib.mkForce (option no);
        };
      }
    ];
    boot.kernelParams = [
      "nosmt"
      "isolcpus=${rtCores}"
      "nohz_full=${rtCores}"
      "rcu_nocbs=${rtCores}"
      "rcu_nocb_poll"
      "irqaffinity=0-2"
      "skew_tick=1"
      "processor.max_cstate=1"
      "split_lock_mitigate=0"
      "kvm_amd.avic=1"
      # Guest RAM: 8 GiB of 1 GiB pages, reserved at boot.
      "default_hugepagesz=1G"
      "hugepagesz=1G"
      "hugepages=8"
    ];
  };
}
