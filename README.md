# Nano OS

**English** · [Castellano](README.es.md)

A minimal, modular operating system of its own, written in Rust. It is not a Linux distribution.

**Version 0.2.1.** Tested in QEMU and, on real hardware, on a single laptop (x86-64, Intel Cherry Trail), where the live image boots to the desktop and the USB keyboard works. ARM64 and RISC-V have only been tested in QEMU. The UHCI, OHCI, EHCI, SPI and GPIO matrix keyboard drivers and Bluetooth **have never been run**. Disks, network cards and USB xHCI use interrupts; tested in QEMU, not on real hardware. With an IOMMU, loadable drivers only reach their own memory. On x86-64 the system can be [updated, with rollback](docs/KERNEL-UPDATE.md).

| | x86-64 | ARM64 and RISC-V |
|---|---|---|
| UEFI boot | ISO or USB stick | FAT disk, no ACPI |
| Installation on an empty disk | yes, with confirmation | yes, with confirmation over the serial port |
| Drivers from the signed repository | disk | disk |
| Disks | virtio, SATA, NVMe, SD/eMMC, USB, IDE, SCSI/SAS/RAID | virtio, SATA, NVMe, SD/eMMC, SCSI/SAS/RAID |
| Network | virtio, Intel, Realtek, PCnet, vmxnet3, USB (CDC-ECM, RNDIS) | virtio, Intel, Realtek, vmxnet3 |
| Keyboard, mouse and screen | PS/2, USB (with hubs and tablets), virtio, VMware mouse, virtio-gpu | virtio, virtio-gpu |
| Processes and HTTP server | yes | yes |
| Desktop | yes | yes |
| [Console](docs/CONSOLE.md) with Linux-like commands | yes | yes |
| Users and file permissions | yes | yes |
| AI | yes | no |

The system speaks English and uses a US keyboard. `NANO_LANG=es` builds the installers and the desktop in Spanish (diagnostics stay in English), and `NANO_KEYBOARD=es` selects the Spanish layout (ASCII signs only).

[MIT](LICENSE) license.

## Requirements

- Stable Rust (tested with 1.100.1) with the `x86_64-pc-windows-msvc` target. It ships `rust-lld`; Visual Studio is not needed to build the image.
- QEMU with its `edk2-*` UEFI firmware (tested with 11.1.0).
- Cargo dependencies for cryptography only (`ed25519-dalek` for signatures; `embedded-tls`, `p256` and `sha2` for HTTPS, plus `rustls` in the development server); no ISO tools.
- For ARM64 and RISC-V, also needed by `cargo xtask test`, `run` and `repo`:

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```

On a non-Windows host: `rustup target add x86_64-pc-windows-msvc` (untested).

## Usage

To try it without installing, `cargo xtask iso live` builds [live images](docs/INSTALL.md#live-image) for the three architectures. `cargo xtask iso <base|core|server|desktop>` builds installation media.

The ISO opens an installer that downloads the drivers and modules it needs from the repository: see [modular installation](docs/INSTALL.md), which also explains how to try it on a real PC.

```powershell
cargo xtask build
```
```powershell
cargo xtask run
```
```powershell
cargo xtask test
```
```powershell
cargo xtask measure
```
```powershell
cargo xtask installer server monitor
```
```powershell
cargo xtask serve
```

- `build` leaves the installer ISO in `build/nano-setup.iso` and its contents in `build/usb`; `run` opens it with network and repository, `boot` starts the installed disk and `demo` starts the sample system without installing.
- `repo` serves the repository on this machine; with `--lan`, on the local network.
- `serve` starts the HTTP server at <http://127.0.0.1:8080/>. `desktop` opens the desktop in a QEMU window.
- `installer` leaves `build/nano-install.iso`, which **installs without asking** on the first empty virtio disk.

Packages are signed with a public development key unless `NANO_SIGNING_KEY` points to your own. If QEMU or the x86-64 firmware are not detected, set `NANO_QEMU` and `NANO_OVMF`.

## Console

The [console](docs/CONSOLE.md) behaves like a Linux shell: line editing, history and Tab; file and text commands with pipes and redirection; `lspci`, `lsusb`, `lsmod`, `rmmod`, `dmesg`; `ip`, `ping`, `nslookup`, `wget`; users with optional passwords, and permissions (`chmod`, `chown`). There are no scripts, wildcards or background jobs.

To test it on the three architectures at once:

```powershell
cargo xtask console
```

## ARM64 and RISC-V

Tested on QEMU's `virt` machines. `virt` boots the kernel directly:

```powershell
cargo xtask virt arm64
```

To install, generate the disk (the address is the repository's as seen from the machine) and serve the repository:

```powershell
cargo xtask virt arm64 media 10.0.2.2:8000
```
```powershell
cargo xtask repo
```

Use `riscv64` instead of `arm64` for RISC-V. Details and limits in the [phase 10 report](docs/reports/PHASE-10.md).

## AI

The model is not included. Download [`stories260K.gguf`](https://huggingface.co/ggml-org/models/tree/main/tinyllamas) (1.1 MiB) into `models/` and run:

```powershell
cargo xtask ai
```

It continues a story inside QEMU. Details and limits in the [phase 9 report](docs/reports/PHASE-9.md).

## Layout

| Path | Contents |
|---|---|
| `crates/nano-kernel` | Core (`no_std`, no `unsafe`), tested on the host |
| `crates/nano-boot` | UEFI boot and x86-64 code |
| `crates/nano-virt` | ARM64 and RISC-V kernel |
| `crates/nano-efi` | ARM64 and RISC-V UEFI loader |
| `crates/nano-loader` | Loader of installed disks on x86-64 |
| `crates/nano-driver` | Driver contract and shared code |
| `crates/nano-abi` | Contract between kernel and programs |
| `crates/nano-gui` | Desktop windows and font |
| `crates/nano-ai` | GGUF reader and inference |
| `crates/nano-user` | User programs |
| `crates/modules`, `crates/macro-modules` | Drivers, module and macromodule manifests |
| `xtask` | Image building, repository, QEMU, tests and measurements |
| `sdk/` | [Application](docs/APPS.md) SDK, examples and [`.nano` packages](docs/PACKAGES.md) |
| `docs/` | [Architecture](docs/ARCHITECTURE.md), [console](docs/CONSOLE.md), [applications](docs/APPS.md), [roadmap](docs/ROADMAP.md), [hardware](docs/HARDWARE.md) and [reports](docs/reports/) |

Code comments and `xtask` messages are in Spanish.
