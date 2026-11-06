#!/usr/bin/env bash
# lambda-vm.service (plan section 03): one port server per VM port and QEMU, in one unit.
# When any of them ends, the unit ends, and systemd starts it again (Restart=always, with a
# start limit). QEMU cannot connect again to a port server, so they live and die together.
#
# The module sets every variable below. The runtime directory holds the sockets and the
# operator's request files; the state directory holds the Windows disks.
set -euo pipefail

run=$LAMBDA_VM_RUN
state=$LAMBDA_VM_STATE
here=$(cd "$(dirname "$0")" && pwd)
# On btrfs, O_DIRECT writes from the guest fail checksums without no-copy-on-write.
chattr +C "$state" 2>/dev/null || true

if [[ ! -f $state/base.qcow2 ]]; then
  echo "lambda-vm: no Windows image in $state; start lambda-vm-install first" >&2
  exit 1
fi
# C: is an overlay on the installed image. A reset request (VmReset) makes a new one.
if [[ -e $run/reset || ! -f $state/user.qcow2 ]]; then
  rm -f "$state/user.qcow2"
  qemu-img create -q -f qcow2 -b base.qcow2 -F qcow2 "$state/user.qcow2"
  rm -f "$run/reset"
fi
[[ -f $state/vars.fd ]] || install -m 600 "$LAMBDA_VM_OVMF/OVMF_VARS.fd" "$state/vars.fd"
rm -f "$run"/port*.sock "$run"/worker*.sock "$run/agent.sock" "$run/qmp.sock" "$run/vnc.sock"

read -r -a vcpu_cores <<<"$LAMBDA_VM_VCPU_CORES"
vcpus=${#vcpu_cores[@]}
pids=()
for ((port = 0; port < LAMBDA_VM_PORTS; port++)); do
  "$LAMBDA_VM_SERVER" --socket "$run/port$port.sock" --size "$LAMBDA_VM_REGION_BYTES" &
  pids+=($!)
done
for ((port = 0; port < LAMBDA_VM_PORTS; port++)); do
  for _ in $(seq 100); do [[ -S $run/port$port.sock ]] && break; sleep 0.05; done
done

args=(
  -name lambda-vm
  -machine q35,accel=kvm,hpet=off,memory-backend=ram
  -object "memory-backend-memfd,id=ram,size=${LAMBDA_VM_MEMORY_GIB}G,share=on${LAMBDA_VM_HUGEPAGES:+,hugetlb=on,hugetlbsize=1G}"
  -cpu host,migratable=no,+invtsc,hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-vpindex,hv-runtime,hv-synic,hv-stimer,hv-stimer-direct,hv-time,hv-frequencies,hv-ipi,hv-tlbflush,hv-avic,hv-crash
  -m "${LAMBDA_VM_MEMORY_GIB}G"
  -smp "$vcpus,sockets=1,cores=$vcpus,threads=1"
  -rtc base=utc,driftfix=none
  -action panic=exit-failure
  -drive "if=pflash,format=raw,readonly=on,file=$LAMBDA_VM_OVMF/OVMF_CODE.fd"
  -drive "if=pflash,format=raw,file=$state/vars.fd"
  -drive "file=$state/user.qcow2,if=none,id=c,format=qcow2,cache=none,aio=native"
  -device ide-hd,drive=c,bus=ide.0,bootindex=1
  -drive "file=$LAMBDA_VM_IMAGE,if=none,id=d,media=cdrom,readonly=on"
  -device ide-cd,drive=d,bus=ide.1
  -device qemu-xhci,id=xhci
  -device virtio-serial-pci,id=vser
  -chardev "socket,id=agent,path=$run/agent.sock,server=on,wait=off"
  -device virtserialport,bus=vser.0,chardev=agent,name=lambda.agent
  -nic none
  -vga std -display none
  -vnc "unix:$run/vnc.sock"
  -qmp "unix:$run/qmp.sock,server=on,wait=off"
)
if [[ -n ${LAMBDA_VM_SMBIOS:-} ]]; then args+=(-smbios "type=1,$LAMBDA_VM_SMBIOS"); fi
if [[ -n ${LAMBDA_VM_UUID:-} ]]; then args+=(-uuid "$LAMBDA_VM_UUID"); fi
# Only the licence key ports pass through, by host bus and port: device numbers change.
for usb in ${LAMBDA_VM_USB_PORTS:-}; do
  args+=(-device "usb-host,bus=xhci.0,hostbus=${usb%%-*},hostport=${usb#*-}")
done
for ((port = 0; port < LAMBDA_VM_PORTS; port++)); do
  args+=(
    -chardev "socket,path=$run/port$port.sock,id=port$port"
    -device "ivshmem-doorbell,chardev=port$port,vectors=1,bus=pcie.0,addr=$(printf '0x%x' $((LAMBDA_VM_FIRST_PCI_DEVICE + port)))"
    -chardev "socket,id=worker$port,path=$run/worker$port.sock,server=on,wait=off"
    -device "virtserialport,bus=vser.0,chardev=worker$port,name=lambda.worker.$port"
  )
done
qemu-system-x86_64 "${args[@]}" &
qemu=$!
pids+=("$qemu")

# Pin: QEMU's own threads to the housekeeping cores, vCPU n to its core, the RT vCPUs (all
# after the Windows vCPUs) at SCHED_FIFO. Threads that QEMU starts later inherit the set.
for _ in $(seq 100); do [[ -S $run/qmp.sock ]] && break; sleep 0.05; done
for task in /proc/"$qemu"/task/*; do taskset -pc "$LAMBDA_VM_HOUSE_CORES" "${task##*/}" >/dev/null; done
python3 "$here/qmp.py" "$run/qmp.sock" '{"execute": "query-cpus-fast"}' |
  python3 -c 'import json,sys; [print(c["cpu-index"], c["thread-id"]) for c in json.load(sys.stdin)["return"]]' |
  while read -r index thread; do
    taskset -pc "${vcpu_cores[$index]}" "$thread" >/dev/null
    if ((index >= LAMBDA_VM_WINDOWS_VCPUS)); then
      chrt -f -p "$LAMBDA_VM_FIFO" "$thread" || echo "lambda-vm: vCPU $index: no SCHED_FIFO" >&2
    fi
  done

# The first child to end ends the unit; the others go with it.
status=0
wait -n "${pids[@]}" || status=$?
kill "${pids[@]}" 2>/dev/null || true
wait || true
echo "lambda-vm: a VM process ended (status $status)" >&2
exit 1
