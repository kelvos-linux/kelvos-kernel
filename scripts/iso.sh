#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

kernel=$1
iso=$2
command_line=${3:-}

mkdir -p build
root=$(mktemp -d "$PWD"/build/iso.XXXXXX)
trap 'rm -rf "$root" "$root.log"' EXIT

mkdir -p "$root/boot/limine" "$root/EFI/BOOT"
cp "$kernel" "$root/boot/kelvos-kernel"
programs=$(dirname "$kernel")
names=(init hello checks objects cycles ipc partner messages revoke random goals)
for name in "${names[@]}"; do cp "$programs/$name" "$root/boot/"; done
cp vendor/limine/{limine-bios.sys,limine-bios-cd.bin,limine-uefi-cd.bin} "$root/boot/limine/"
cp vendor/limine/BOOTX64.EFI "$root/EFI/BOOT/"
cat > "$root/boot/limine/limine.conf" <<CONF
timeout: 0
serial: yes

/KelvOS
    protocol: limine
    path: boot():/boot/kelvos-kernel
    cmdline: $command_line
CONF
for name in "${names[@]}"; do
    echo "    module_path: boot():/boot/$name" >> "$root/boot/limine/limine.conf"
done

mkdir -p "$(dirname "$iso")"
if ! xorriso -as mkisofs -quiet -R -J \
    -b boot/limine/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
    --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
    --protective-msdos-label "$root" -o "$iso" 2> "$root.log"; then
    cat "$root.log" >&2
    exit 1
fi
