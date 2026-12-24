# Phase V0: the Windows plug-in VM probe

Phase V0 of the Windows plug-in VM asks one question: can a Windows guest answer a
rack lane at 32 frames and 96 kHz inside the window that the reference show gives its
channel racks? This harness builds that guest by hand and measures it.

It is not the product VM, which is in `nix/` (`vm-module.nix`, `vm-image.nix`, `lambda-vm/`).
The harness is also the VM of the only two tests with a real Windows worker (below). It has two VM ports, the
layout for devbox, no network device and no display window.

## What runs

- Two `sp-ivshmem-server` processes from Superposition, one per VM port.
- QEMU with OVMF, the Hyper-V enlightenments, one `ivshmem-doorbell` device per port at
  PCI 00:10.0 and 00:11.0, a USB stick with the payload, COM1 to `$V0_DIR/com1.log`.
- In the guest: the virtio-win IVSHMEM driver (upstream build 0.1-161, pinned by hash) and
  `vm-probe guest` on each port, started at every logon (`guest/run.cmd`).
- On the host: `vm-probe host` on each port (`vm.sh measure`).

## Use

Tools: `nix shell nixpkgs#qemu nixpkgs#mtools nixpkgs#dosfstools nixpkgs#unzip nixpkgs#openssl`.
Build Superposition's binaries from the revision that `Cargo.toml` pins:

```sh
cargo build --release -p vm-probe -p sp-ivshmem                      # Linux
cargo build --release -p vm-probe --target x86_64-pc-windows-gnu    # the guest probe
export SP_BIN=$SUPERPOSITION/target/release
export SP_PROBE_EXE=$SUPERPOSITION/target/x86_64-pc-windows-gnu/release/vm-probe.exe
export V0_ISO=/path/to/windows.iso

tools/vm-v0/vm.sh payload     # the USB stick: answer file, scripts, driver, probe
tools/vm-v0/vm.sh install     # 20-40 minutes; watch with `vm.sh shot /tmp/s.png`
# The install ends at the desktop; COM1 shows "first logon done".
tools/vm-v0/vm.sh pin --fifo  # vCPUs on cores 3 4 5, RT vCPUs 1 and 2 at FIFO 95
tools/vm-v0/vm.sh measure --frames 32 --rate 96000 --seconds 1800 --realtime
tools/vm-v0/vm.sh stop
```

After a change to the guest scripts or the probe: `vm.sh payload`, then restart the VM.
`guest/logon.cmd` copies the newer payload from the stick at each logon.

## Agent mode

With `V0_MODE=agent` the guest runs the product's agent in place of the probe, with the
Windows worker and scanner from `SP_WINDOWS_BIN` and the VST3 bundles in `V0_VST3`. Two
ignored tests need it, with the Lambda Test FX plug-in installed. `LAMBDA_TEST_VM_DIR` names
the VM's directory:

```sh
cargo test -p lambda-host vm::e2e -- --ignored --nocapture
cargo test -p lambda-host --test plugins_vm -- --ignored
```

## The V0a boot entry

`devbox-v0.nix` adds a boot entry "lambda-v0" to devbox: a PREEMPT_RT build of the same
kernel, SMT off, cores 3-5 isolated for the vCPUs, 8 GiB of 1 GiB pages. Import it from
devbox's configuration, switch, and pick the entry at boot. The default entry does not
change. Variant screening and the 8-hour soak run in this entry.

## Screening results (6 November 2026)

devbox, the default boot entry (no PREEMPT_RT, no isolated cores), 32 frames at 96 kHz
(window 333 µs), both ports at once. Round trip per block, port 0 / port 1:

| Run | Blocks per port | p50 µs | p99 µs | p99.99 µs | Worst ms | Late blocks |
|---|---|---|---|---|---|---|
| vCPU threads not real-time, 27 s | 81,000 | 51 / 33 | 287 / 148 | 8,704 / 7,501 | 191 / 159 | 754 / 516 |
| `pin --fifo`, 60 s | 176,000 | 53 / 46 | 105 / 103 | 10,000 / 10,000 | 127 / 127 | 131 / 127 |
| `pin --fifo`, 60 s | 180,000 | 40 / 17 | 83 / 63 | 313 / 313 | 100 / 98 | 16 / 17 |
| `pin --fifo`, 120 s | 359,000 | 58 / 39 | 98 / 98 | 675 / 768 | 58 / 36 | 95 / 108 |

No block was lost and no ring failed. The late blocks are stalls of 8 to 191 ms that both
ports see at the same time: the host preempts the vCPU threads. They screen the design;
they do not pass the gate. The gate (no late block in 8 hours) needs the V0a boot entry.

## Limits of this harness

- `guest/` holds this harness's own logon scripts (they copy the payload to C: and can
  run the probe). The answer file is the product's (`nix/lambda-vm/guest/`), with the
  payload folder renamed.

- The answer file wipes disk 0. The VM's only disk is its own `disk.qcow2`.
- On btrfs, `$V0_DIR` is no-copy-on-write (`chattr +C`). Without it, QEMU's `O_DIRECT`
  writes fail btrfs checksums when the guest changes a buffer in flight.
- UAC is off and the local account `lambda` has the password `lambda`. The guest has no
  network device.
- Without the V0 boot entry (PREEMPT_RT, `isolcpus`, `nohz_full`), the host cores are
  shared with the desktop. Such numbers screen variants; they do not pass the gate.
- On the default boot entry, never give vCPU 0 (the Windows vCPU) a real-time priority.
  It is busy, so a FIFO thread there takes its core from the kernel's own threads. On
  14 November 2026 that stalled the GPU driver and froze devbox's desktop within seconds.
  `vm.sh pin --fifo` leaves vCPU 0 at the normal priority for this reason. The two
  real-time vCPUs sleep between blocks, but under a heavy host load do not use `--fifo`
  at all: wait for a quiet machine.
