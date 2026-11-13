#!/usr/bin/env bash
# Phase V0 of the Windows plug-in VM plan: one Windows guest with two VM ports, run by hand.
#
#   vm.sh payload           build the USB payload: answer file, guest scripts, probe, driver
#   vm.sh install           new disk, boot the Windows ISO, unattended install
#   vm.sh start             start the port servers and the VM from its disk
#   vm.sh stop              shut Windows down (ACPI, then QMP quit after 90 s) and stop the
#                           port servers
#   vm.sh pin [--fifo]      pin vCPU n to host core V0_VCPU_CORES[n] (default 3 4 5), the
#                           QEMU main and I/O threads to V0_HOUSE_CORES; --fifo puts the
#                           RT vCPUs (all but vCPU 0) at SCHED_FIFO V0_FIFO (default 95)
#   vm.sh measure ARGS...   run `vm-probe host` on every port at once, one host core each
#                           (V0_HOST_CORES, default 1 2); reports go to $V0_DIR/reports
#   vm.sh shot FILE.png     a screenshot of the VM screen
#   vm.sh qmp JSON          one QMP command
#
# Environment:
#   V0_DIR        state: disk, firmware variables, sockets, logs (~/.local/share/lambda-vm-v0)
#   V0_ISO        the Windows ISO (install only)
#   SP_BIN        a directory with Superposition's Linux `sp-ivshmem-server`
#   SP_PROBE_EXE  Superposition's Windows `vm-probe.exe` (payload only)
#   V0_MODE       probe (the default): vm-probe on each port. agent: the guest agent with
#                 the Windows worker and scanner from SP_WINDOWS_BIN and the VST3 bundles
#                 in V0_VST3 (folders of *.vst3), for an end-to-end run.
#   SP_WINDOWS_BIN  Superposition's Windows release directory (agent mode)
#
# The VM has no network device and no display window: the screen is VNC on a Unix socket and
# QMP screenshots. Tools: qemu, mtools, dosfstools, unzip, openssl, python3 (see README.md).
set -euo pipefail
unset LD_LIBRARY_PATH

here=$(cd "$(dirname "$0")" && pwd)
dir=${V0_DIR:-$HOME/.local/share/lambda-vm-v0}
ports=(0 1)
# The IVSHMEM driver: virtio-win upstream build 0.1-161, the newest build that ships it.
driver_url=https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/upstream-virtio/virtio-win10-prewhql-0.1-161.zip
driver_sha256=e99f15320b5617c64784776ef4803248eefe1607d6e636948df618dee9909dd8
# Port n is PCI 00:(0x10 + n).0, as sp_shared_memory_os::VM_PORT_FIRST_PCI_DEVICE says.
first_port_device=16
region_bytes=2097152

mkdir -p "$dir"
# On btrfs the disk image must be no-copy-on-write: with cache=none (O_DIRECT) the guest can
# change a buffer while it is written, and btrfs then fails the block's checksum on read.
# New files in the directory inherit the flag. Other file systems ignore it.
chattr +C "$dir" 2>/dev/null || true

ovmf() {
  if [[ -z ${OVMF_DIR:-} ]]; then
    OVMF_DIR=$(nix build --no-link --print-out-paths nixpkgs#OVMF.fd)/FV
  fi
  echo "$OVMF_DIR"
}

qmp() {
  python3 "$here/../../nix/lambda-vm/qmp.py" "$dir/qmp.sock" "$@"
}

payload() {
  : "${SP_PROBE_EXE:?set SP_PROBE_EXE to vm-probe.exe}"
  local zip=$dir/virtio-win10-prewhql-0.1-161.zip root=$dir/payload
  if [[ ! -f $zip ]]; then
    curl -sSfL -o "$zip.part" "$driver_url"
    mv "$zip.part" "$zip"
  fi
  echo "$driver_sha256  $zip" | sha256sum -c --quiet
  rm -rf "$root"
  mkdir -p "$root/lambda-v0/drivers/ivshmem"
  unzip -q -j "$zip" 'Win10/amd64/ivshmem.inf' 'Win10/amd64/ivshmem.sys' 'Win10/amd64/ivshmem.cat' \
    -d "$root/lambda-v0/drivers/ivshmem"
  # The catalogue's Red Hat signing certificate, for the guest's TrustedPublisher store.
  openssl pkcs7 -inform DER -in "$root/lambda-v0/drivers/ivshmem/ivshmem.cat" -print_certs |
    awk '/^subject=.*O=Red Hat/ {take=1} take {print} /END CERTIFICATE/ {if (take) exit}' |
    openssl x509 -outform DER -out "$root/lambda-v0/drivers/redhat.cer"
  for file in "$here"/guest/*.cmd; do
    sed 's/$/\r/' "$file" >"$root/lambda-v0/$(basename "$file")"
  done
  # The product guest's answer file, with this harness's payload folder.
  sed -e 's/\\lambda\\firstlogon/\\lambda-v0\\firstlogon/g' -e 's/$/\r/' \
    "$here/../../nix/lambda-vm/guest/autounattend.xml" >"$root/autounattend.xml"
  grep -q 'lambda-v0\\firstlogon' "$root/autounattend.xml"
  cp "$SP_PROBE_EXE" "$root/lambda-v0/vm-probe.exe"
  if [[ ${V0_MODE:-probe} == agent ]]; then
    : "${SP_WINDOWS_BIN:?set SP_WINDOWS_BIN for agent mode}"
    cp "$SP_WINDOWS_BIN"/{sp-vm-agent,sp-plugin-worker,sp-plugin-scanner}.exe "$root/lambda-v0/"
    : >"$root/lambda-v0/agent.mode"
    echo v0 >"$root/lambda-v0/image-id.txt"
    mkdir -p "$root/lambda-v0/vst3"
    for folder in ${V0_VST3:-}; do cp -rL "$folder"/*.vst3 "$root/lambda-v0/vst3/"; done
    chmod -R u+w "$root/lambda-v0/vst3"
  fi
  # The virtio-serial driver for the agent's ports, from nixpkgs' virtio-win.
  local virtio_win
  virtio_win=${VIRTIO_WIN:-$(nix build --no-link --print-out-paths nixpkgs#virtio-win)}
  mkdir -p "$root/lambda-v0/drivers/vioserial"
  cp "$virtio_win"/vioserial/w11/amd64/vioser.{inf,sys,cat} "$root/lambda-v0/drivers/vioserial/"
  chmod -R u+w "$root/lambda-v0/drivers/vioserial"
  rm -f "$dir/payload.img"
  mkfs.fat -C -n LAMBDAV0 "$dir/payload.img" 65536 >/dev/null
  mcopy -i "$dir/payload.img" -s "$root"/* ::
  echo "payload: $dir/payload.img"
}

start_servers() {
  : "${SP_BIN:?set SP_BIN to the directory with sp-ivshmem-server}"
  for port in "${ports[@]}"; do
    local socket=$dir/port$port.sock
    if [[ -f $dir/port$port.pid ]] && kill -0 "$(cat "$dir/port$port.pid")" 2>/dev/null; then
      continue
    fi
    rm -f "$socket"
    "$SP_BIN/sp-ivshmem-server" --socket "$socket" --size "$region_bytes" \
      >>"$dir/port$port.log" 2>&1 &
    echo $! >"$dir/port$port.pid"
    for _ in $(seq 50); do [[ -S $socket ]] && break; sleep 0.1; done
  done
}

start_vm() {
  local fw
  fw=$(ovmf)
  [[ -f $dir/vars.fd ]] || install -m 644 "$fw/OVMF_VARS.fd" "$dir/vars.fd"
  local args=(
    -name lambda-v0
    -machine q35,accel=kvm,hpet=off
    -cpu host,migratable=no,+invtsc,hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-vpindex,hv-runtime,hv-synic,hv-stimer,hv-stimer-direct,hv-time,hv-frequencies,hv-ipi,hv-tlbflush,hv-avic
    -smp 3,sockets=1,cores=3,threads=1
    -m 8G
    -rtc base=utc,driftfix=none
    -drive "if=pflash,format=raw,readonly=on,file=$fw/OVMF_CODE.fd"
    -drive "if=pflash,format=raw,file=$dir/vars.fd"
    -drive "file=$dir/disk.qcow2,if=none,id=disk0,format=qcow2,cache=none,aio=native"
    -device ide-hd,drive=disk0,bus=ide.0,bootindex=1
    -device qemu-xhci,id=xhci
    -drive "file=$dir/payload.img,if=none,id=stick,format=raw"
    -device usb-storage,bus=xhci.0,drive=stick,removable=on
    -device virtio-serial-pci,id=vser
    -chardev "socket,id=agent,path=$dir/agent.sock,server=on,wait=off"
    -device virtserialport,bus=vser.0,chardev=agent,name=lambda.agent
    -nic none
    -vga std -display none
    -vnc "unix:$dir/vnc.sock"
    -serial "file:$dir/com1.log"
    -qmp "unix:$dir/qmp.sock,server=on,wait=off"
  )
  if [[ ${1:-} == iso ]]; then
    args+=(-drive "file=${V0_ISO:?set V0_ISO to the Windows ISO},if=none,id=cd0,media=cdrom,readonly=on"
      -device ide-cd,drive=cd0,bus=ide.1,bootindex=2)
  fi
  for port in "${ports[@]}"; do
    args+=(-chardev "socket,path=$dir/port$port.sock,id=port$port"
      -device "ivshmem-doorbell,chardev=port$port,vectors=1,bus=pcie.0,addr=$(printf '0x%x' $((first_port_device + port)))"
      -chardev "socket,id=worker$port,path=$dir/worker$port.sock,server=on,wait=off"
      -device "virtserialport,bus=vser.0,chardev=worker$port,name=lambda.worker.$port")
  done
  rm -f "$dir/qmp.sock" "$dir/agent.sock" "$dir"/worker*.sock
  # In the background, not -daemonize: its messages go to qemu.log, not /dev/null.
  nohup qemu-system-x86_64 "${args[@]}" >>"$dir/qemu.log" 2>&1 &
  echo $! >"$dir/qemu.pid"
  for _ in $(seq 50); do [[ -S $dir/qmp.sock ]] && break; sleep 0.1; done
  echo "vm: started, pid $(cat "$dir/qemu.pid")"
}

pin() {
  local cores=(${V0_VCPU_CORES:-3 4 5}) house=${V0_HOUSE_CORES:-0-2} fifo=${V0_FIFO:-95}
  local pid
  pid=$(cat "$dir/qemu.pid")
  # Every QEMU thread to the housekeeping cores first, then each vCPU to its own core.
  for task in /proc/"$pid"/task/*; do taskset -pc "$house" "$(basename "$task")" >/dev/null; done
  qmp '{"execute": "query-cpus-fast"}' |
    python3 -c 'import json,sys; [print(c["cpu-index"], c["thread-id"]) for c in json.load(sys.stdin)["return"]]' |
    while read -r index thread; do
      taskset -pc "${cores[$index]}" "$thread" >/dev/null
      if [[ ${1:-} == --fifo && $index -gt 0 ]]; then chrt -f -p "$fifo" "$thread"; fi
      echo "vCPU $index: thread $thread on core ${cores[$index]} ($(chrt -p "$thread" | sed -n 's/.*policy: //p' | head -1))"
    done
}

measure() {
  : "${SP_BIN:?set SP_BIN to the directory with vm-probe}"
  local cores=(${V0_HOST_CORES:-1 2}) stamp
  stamp=$(date +%Y%m%d-%H%M%S)
  mkdir -p "$dir/reports"
  local pids=()
  for port in "${ports[@]}"; do
    "$SP_BIN/vm-probe" host --socket "$dir/port$port.sock" --port "$port" --cpu "${cores[$port]}" "$@" \
      >"$dir/reports/$stamp-port$port.json" 2> >(sed "s/^/port $port: /" >&2) &
    pids+=($!)
  done
  local status=0
  for pid in "${pids[@]}"; do wait "$pid" || status=1; done
  for port in "${ports[@]}"; do
    python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); print(sys.argv[2], {k: r[k] for k in r if k != "histogram_us"})' \
      "$dir/reports/$stamp-port$port.json" "port $port" || true
  done
  return $status
}

case ${1:-} in
  payload) payload ;;
  install)
    if [[ -e $dir/disk.qcow2 && ${2:-} != --force ]]; then
      echo "vm.sh: $dir/disk.qcow2 exists; pass --force to replace it" >&2
      exit 1
    fi
    rm -f "$dir/vars.fd" "$dir/disk.qcow2"
    qemu-img create -q -f qcow2 "$dir/disk.qcow2" 64G
    start_servers
    start_vm iso
    # The ISO waits for a key before it boots ("Press any key to boot from CD").
    qmp --keys spc 20
    ;;
  start)
    start_servers
    start_vm
    ;;
  stop)
    if [[ -S $dir/qmp.sock ]] && kill -0 "$(cat "$dir/qemu.pid")" 2>/dev/null; then
      qmp '{"execute": "system_powerdown"}' >/dev/null || true
      for _ in $(seq 90); do kill -0 "$(cat "$dir/qemu.pid")" 2>/dev/null || break; sleep 1; done
      if kill -0 "$(cat "$dir/qemu.pid")" 2>/dev/null; then qmp '{"execute": "quit"}' >/dev/null || true; fi
    fi
    for port in "${ports[@]}"; do
      if [[ -f $dir/port$port.pid ]]; then kill "$(cat "$dir/port$port.pid")" 2>/dev/null || true; fi
      rm -f "$dir/port$port.pid"
    done
    ;;
  pin) pin "${2:-}" ;;
  measure) shift; measure "$@" ;;
  shot) qmp "{\"execute\": \"screendump\", \"arguments\": {\"filename\": \"$(realpath -m "${2:?FILE.png}")\", \"format\": \"png\"}}" ;;
  qmp) qmp "${2:?JSON}" ;;
  *) sed -n '2,20p' "$0" >&2; exit 2 ;;
esac
