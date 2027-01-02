# KelvOS

A capability-based microkernel for x86-64, written in Rust.

KelvOS has processes, threads, messages, shared memory, notifications and revocable handles, and runs on several CPUs. Device drivers are normal programs. The ABI is stable as version 1. It has been tested only in QEMU.

The only driver so far is an example for a virtio network card: [`user/src/bin/network.rs`](user/src/bin/network.rs).

The design is described in [Kernel Architecture](doc/ARCHITECTURE.md).

## Set up (Ubuntu or Debian)

```bash
sudo apt install just qemu-system-x86 xorriso gdb gcc
cargo --version
```

The second command, run in this folder, installs the compiler version from `rust-toolchain.toml`.

## Commands

| Command | What it does |
|---|---|
| `just run` | Boot in QEMU with a network card. Quit with `Ctrl+A`, then `X` |
| `just run 4` | The same with 4 CPUs |
| `just profile=release run` | The same with an optimized kernel |
| `just check` | Formatting and lints |
| `just debug`, `just gdb` | Debug, using two terminals |

## Layout

| Path | Contents |
|---|---|
| `kernel/src/main.rs` | Kernel entry |
| `kernel/src/boot.rs` | Bootloader interface, the only file that knows Limine |
| `kernel/src/arch/` | CPU-specific code |
| `kernel/src/memory/` | Frames, heap, page tables and address spaces |
| `abi/` | Numbers and types shared by the kernel and programs |
| `elf/` | Program file reader |
| `sdk/` | System call wrappers for programs |
| `user/` | User programs |
| `scripts/` | ISO script |
| `vendor/limine/` | Bootloader files |
| `doc/` | Architecture document |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems as described in [SECURITY.md](SECURITY.md).

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Unless you state otherwise, any contribution you submit for inclusion in KelvOS is under the same license.

The bootloader files in `vendor/limine/` have their own [license](vendor/limine/LICENSE).
