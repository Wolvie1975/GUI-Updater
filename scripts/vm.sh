#!/bin/sh
# Throwaway Fedora VMs for testing real upgrades. Files live outside the repository.
#   vm.sh start NAME [--headless]   boot a VM (window by default)
#   vm.sh ssh NAME [COMMAND...]     run a command in it
#   vm.sh stop NAME                 shut it down cleanly
#   vm.sh reset NAME                put it back to the shared starting disk
# NAME is "app" (upgraded by our program), "dnf" (upgraded by dnf), "desktop" (has a
# desktop, for testing the window), "desktop-base" (its starting disk) or "base"
# (the first starting disk; changing a starting disk breaks the VMs that use it).
# Log in as "test" with the password "test".
set -eu
dir=${SYSTEM_UPDATER_VM_DIR:-$HOME/.local/share/system-updater-vm}
usage() { sed -n '2,11s/^# \{0,1\}//p' "$0"; exit 2; }
[ $# -ge 2 ] || usage
action=$1 name=$2
shift 2
case $name in
    base) port=2220 ;;
    app) port=2221 ;;
    dnf) port=2222 ;;
    desktop) port=2223 ;;
    desktop-base) port=2224 ;;
    *) usage ;;
esac
start_disk=base
[ "$name" != desktop ] || start_disk=desktop-base
disk=$dir/$name.qcow2 pidfile=$dir/$name.pid

running() { [ -f "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null; }
in_vm() {
    ssh -q -i "$dir/id_ed25519" -p "$port" -o IdentitiesOnly=yes -o ConnectTimeout=3 \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null test@127.0.0.1 "$@"
}

case $action in
start)
    if running; then echo "$name is already running"; exit 0; fi
    display=gtk
    [ "${1:-}" = --headless ] && display=none
    # SSH is reachable from this computer only.
    qemu-system-x86_64 -name "updater-$name" -machine q35,accel=kvm -cpu host -smp 2 -m 3072 \
        -drive "file=$disk,if=virtio" -drive "file=$dir/seed.iso,if=virtio,format=raw,readonly=on" \
        -nic "user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:$port-:22" \
        -device virtio-vga -device virtio-tablet-pci -display "$display" -serial "file:$dir/$name.log" \
        -qmp "unix:$dir/$name.qmp,server=on,wait=off" \
        -pidfile "$pidfile" >"$dir/$name.qemu.log" 2>&1 &
    ;;
ssh) in_vm "$@" ;;
stop)
    running || { echo "$name is not running"; exit 0; }
    in_vm sudo systemctl poweroff || true
    for _ in $(seq 60); do running || exit 0; sleep 1; done
    echo "$name did not shut down" >&2; exit 1
    ;;
reset)
    [ "$name" != base ] || { echo "base cannot be reset" >&2; exit 1; }
    if running; then echo "stop $name first" >&2; exit 1; fi
    qemu-img create -q -f qcow2 -b "$dir/$start_disk.qcow2" -F qcow2 "$disk"
    ;;
*) usage ;;
esac
