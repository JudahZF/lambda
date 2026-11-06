#!/usr/bin/env bash
# lambda-vm-install.service (plan section 07): the first install of the user's Windows ISO,
# unattended, into $LAMBDA_VM_STATE/base.qcow2. About 30-60 minutes, once.
#
# A small FAT stick carries the answer file; Windows Setup prefers it to one on the ISO. The
# D: image carries the drivers and the first-logon script, which writes "lambda: first logon
# done" to COM1. Then the guest is shut down and the disk becomes the base image.
set -euo pipefail

state=$LAMBDA_VM_STATE
work=$state/install
here=$(cd "$(dirname "$0")" && pwd)

if [[ -f $state/base.qcow2 ]]; then
  echo "lambda-vm-install: $state/base.qcow2 exists; remove it to install again" >&2
  exit 0
fi
iso=${LAMBDA_VM_ISO:?the module sets the Windows ISO}
rm -rf "$work"
chattr +C "$state" 2>/dev/null || true
mkdir -p "$work"
# On btrfs, O_DIRECT writes from the guest fail checksums without no-copy-on-write.
chattr +C "$work" 2>/dev/null || true

mkfs.fat -C -n LAMBDAANS "$work/answer.img" 1440 >/dev/null
mcopy -i "$work/answer.img" "$here/guest/autounattend.xml" ::autounattend.xml
qemu-img create -q -f qcow2 "$work/disk.qcow2" "${LAMBDA_VM_DISK_GIB}G"
install -m 600 "$LAMBDA_VM_OVMF/OVMF_VARS.fd" "$work/vars.fd"

qemu-system-x86_64 \
  -name lambda-vm-install \
  -machine q35,accel=kvm \
  -cpu host,migratable=no,hv-relaxed,hv-vapic,hv-spinlocks=0x1fff,hv-time \
  -smp 4,sockets=1,cores=4,threads=1 -m 8G \
  -drive "if=pflash,format=raw,readonly=on,file=$LAMBDA_VM_OVMF/OVMF_CODE.fd" \
  -drive "if=pflash,format=raw,file=$work/vars.fd" \
  -drive "file=$work/disk.qcow2,if=none,id=c,format=qcow2,cache=none,aio=native" \
  -device ide-hd,drive=c,bus=ide.0,bootindex=1 \
  -drive "file=$iso,if=none,id=setup,media=cdrom,readonly=on" \
  -device ide-cd,drive=setup,bus=ide.1,bootindex=2 \
  -drive "file=$LAMBDA_VM_IMAGE,if=none,id=d,media=cdrom,readonly=on" \
  -device ide-cd,drive=d,bus=ide.2 \
  -device qemu-xhci,id=xhci \
  -drive "file=$work/answer.img,if=none,id=answer,format=raw" \
  -device usb-storage,bus=xhci.0,drive=answer,removable=on \
  -nic none -vga std -display none \
  -serial "file:$work/com1.log" \
  -qmp "unix:$work/qmp.sock,server=on,wait=off" &
qemu=$!

# The ISO asks for a key before it boots.
for _ in $(seq 100); do [[ -S $work/qmp.sock ]] && break; sleep 0.1; done
python3 "$here/qmp.py" "$work/qmp.sock" --keys spc 20

deadline=$((SECONDS + 2 * 3600))
until grep -aq "lambda: first logon done" "$work/com1.log" 2>/dev/null; do
  if ! kill -0 "$qemu" 2>/dev/null || ((SECONDS > deadline)); then
    echo "lambda-vm-install: the install did not finish; see $work/com1.log" >&2
    kill "$qemu" 2>/dev/null || true
    exit 1
  fi
  sleep 5
done
python3 "$here/qmp.py" "$work/qmp.sock" '{"execute": "system_powerdown"}' >/dev/null
wait "$qemu" || true
mv "$work/disk.qcow2" "$state/base.qcow2"
mv "$work/vars.fd" "$state/vars.fd"
rm -rf "$work"
echo "lambda-vm-install: $state/base.qcow2 is ready"
