<div align="center">

# Nano OS

**A small, modular operating system written from scratch in Rust.**
Not a Linux distribution.

**English** · [Castellano](README.es.md)

Version 0.2.1 · x86-64 · ARM64 · RISC-V · [MIT license](LICENSE)

<img src="docs/images/desktop.png" alt="Nano OS desktop in QEMU" width="720">

</div>

## What it is

Nano OS boots through UEFI, detects the machine and loads only what that machine needs. The base image is around a megabyte; everything else is downloaded, signed, from a repository.

- **Truly modular.** Drivers are separate signed packages. The installer picks those your hardware asks for.
- **Three architectures.** x86-64, ARM64 and RISC-V share the same core.
- **A console you already know.** Linux-like commands, with pipes, users and permissions.
- **Other systems' files.** Reads and writes FAT32, exFAT, ext2/3/4 and NTFS.
- **Safe where it can be.** Logic core without `unsafe`, isolated processes, signed packages, TLS 1.3 and IOMMU DMA isolation for loadable drivers.
- **Desktop, server and AI.** Windows, an HTTP server and inference with a small model (AI on x86-64 only).
- **Updates with rollback** on x86-64.

## Try it

With stable Rust and QEMU installed:

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```
```powershell
cargo xtask iso live
```
```powershell
cargo xtask run
```

The first `xtask` command builds [live images](docs/INSTALL.md#live-image), which write to no disk; the second opens the installer in QEMU. Ready-made images are also in the [releases](https://github.com/codigominimo/Nano-OS/releases).

## Where it stands

This is a project in development, not a daily-use system. Almost everything is tested **in QEMU only**.

| Area | Status |
|---|---|
| Boot, memory, processes, installation, network, desktop | tested in QEMU |
| Disks (virtio, SATA, NVMe, SD/eMMC, USB, IDE, SCSI/SAS/RAID) | tested in QEMU |
| Interrupts and IOMMU (VT-d, SMMUv3, RISC-V) | tested in QEMU |
| Live image on real hardware | one x86-64 laptop: desktop and USB keyboard |
| Laptops: I2C-HID, touch, accelerometers (stage 6) | **written, not validated on any machine** |
| UHCI, OHCI, EHCI, SPI, matrix keypad, Bluetooth | **never run** |
| Wi-Fi, sound for programs, battery | does not exist |

Installing to disk has been tried on one machine: a Medion tablet with eMMC.

The system speaks English with a US keyboard; `NANO_LANG=es` and `NANO_KEYBOARD=es` build the Spanish language and layout.

## Documentation

| | |
|---|---|
| [Installation](docs/INSTALL.md) | media, profiles, drivers, real PC and limits |
| [Console](docs/CONSOLE.md) | commands, users and permissions |
| [Architecture](docs/ARCHITECTURE.md) | how it is built and why |
| [Hardware](docs/HARDWARE.md) | drivers, the state of each and the plan |
| [Applications](docs/APPS.md), [SDK](docs/SDK.md), [packages](docs/PACKAGES.md) | writing programs for Nano OS |
| [Updates](docs/KERNEL-UPDATE.md) | updating and rolling back |
| [Roadmap](docs/ROADMAP.md) and [reports](docs/reports/) | done and pending |

## Developing

| Command | What it does |
|---|---|
| `cargo xtask build` | installer ISO in `build/nano-setup.iso` |
| `cargo xtask run` / `boot` | install in QEMU / boot what was installed |
| `cargo xtask iso <live\|base\|core\|server\|desktop>` | live or installation images |
| `cargo xtask virt arm64` (or `riscv64`) | boot the other architectures |
| `cargo xtask console` | test the console on all three |
| `cargo xtask test` | full test suite |

Needs stable Rust (tested with 1.100.1, host `x86_64-pc-windows-msvc`) and QEMU with `edk2-*` UEFI firmware (tested with 11.1.0). Packages are signed with a public development key unless you set `NANO_SIGNING_KEY`. If QEMU is not found, set `NANO_QEMU` and `NANO_OVMF`.

Code lives in `crates/` (core in `nano-kernel`, boot in `nano-boot` and `nano-virt`, drivers in `modules`), tools in `xtask` and the SDK in `sdk/`.
