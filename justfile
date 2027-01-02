target := "x86_64-unknown-none"
kernel := "target" / target / "debug/kelvos-kernel"
iso := "build/kelvos.iso"
network := "-netdev user,id=net -device virtio-net-pci,netdev=net,disable-legacy=on,iommu_platform=on,romfile="
qemu := "qemu-system-x86_64 -machine q35 -m 256M -no-reboot " + network + " -cdrom " + iso

# Show all commands
default:
    @just --list

# Build the ISO
build: _kernel
    scripts/iso.sh {{kernel}} {{iso}}

# Boot in QEMU (quit: Ctrl+A, X)
run cpus="1": build
    {{qemu}} -smp {{cpus}} -nographic

# Start QEMU paused for GDB
debug: build
    {{qemu}} -nographic -s -S

# Attach GDB to `just debug`
gdb:
    gdb {{kernel}} -ex "target remote :1234" -ex "hbreak _start" -ex "continue"

# Check formatting and lints
check:
    cargo fmt --all --check
    cargo clippy --package kelvos-kernel --package kelvos-user --target {{target}} -- -D warnings

# Remove build files
clean:
    cargo clean
    rm -rf build

_kernel:
    cargo build --package kelvos-kernel --package kelvos-user --target {{target}}
