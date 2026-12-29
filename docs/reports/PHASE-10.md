# Phase 10 — ARM64 and RISC-V

**English** · [Castellano](PHASE-10.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Delivered

- `nano-virt`: boot on QEMU's `virt` machines for AArch64 (EL1) and RISC-V (S mode over OpenSBI), loaded with `-kernel`.
- On both: serial console, exceptions, memory map from the device tree, frame allocator, heap, identity paging and timer.
- Paging: read-only code, non-executable data, null page and stack guard unmapped.
- In `nano-kernel`, portable and tested on the host: `fdt` and `paging39` (three levels, Sv39 and AArch64).
- Allocator, heap and memory accounting are the same as on x86-64.

## Usage

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```
```powershell
cargo xtask virt arm64
```
```powershell
cargo xtask virt riscv64
```

## Tests run (QEMU 11.1.0, 256 MiB, TCG)

`cargo xtask test`: exit code 0, with the earlier x86-64 tests and these on `arm64` (cortex-a57) and `riscv64`:

| Case | Expected result |
|---|---|
| `boot` | Full battery and `NANO READY` |
| `selftest-panic` | Panic reported |
| `selftest-null` | Reading address 0 rejected |
| `selftest-write-code` | Writing to code rejected |
| `selftest-exec-data` | Executing data rejected |
| `selftest-overflow` | Stack overflow reported |

## Measurements

| Measure | ARM64 | RISC-V |
|---|---|---|
| ELF (bytes) | 92,368 | 26,992 |
| Image in RAM, with stacks (KiB) | 112 | 108 |
| Page tables (KiB) | 24 | 28 |
| Free RAM at the end (KiB) | 260,688 | 261,284 |

Boot time was not measured. The ARM64 ELF came out identical on rebuild; the RISC-V one was not checked.

## Drivers (added later)

| Driver | ARM64 | RISC-V | Tested on |
|---|---|---|---|
| PCIe bus (ECAM from the device tree, bus 0, BAR assignment) | yes | yes | QEMU |
| `virtio-blk` disk (signed package from the repository) | yes | yes | QEMU: read and write |
| `ahci` (SATA), `nvme` and `sdhci` (SD and eMMC) disks, from the repository | yes | yes | QEMU: read and write |
| `virtio-scsi`, `pvscsi`, `megaraid` and `mptsas` SCSI disks, from the repository | yes | yes | QEMU: read and write |
| `virtio-rng` randomness | yes | yes | QEMU |
| `virtio-net` network (same code as x86-64) | yes | yes | QEMU: address over DHCP |

Network and randomness are linked into the kernel. Disk drivers are downloaded: the kernel receives the address in the boot argument `nano.repo=a.b.c.d:port`, checks the signature of the catalog and of the package (for example `nvme.aarch64.npk` or `.riscv64.npk`, a relocatable ELF) and loads it with per-segment permissions. Without a repository there is no disk. Nothing is installed on it or saved from the download, and the kernel only reads the disk at boot (writing belongs to the test).

## Limits

- No processes, system calls, repository programs, server, keyboard, screen, desktop or AI: those remain x86-64 only. No PCI bridges or USB.
- They boot over UEFI from a FAT disk (`nano-efi` carries the kernel inside and takes the device tree and memory map from the firmware), tested only with QEMU's EDK II with `acpi=off`. On ARM64 it accepts the firmware handing over at EL1 or EL2 (in that case it drops to EL1; the kernel does not use EL2). No ACPI, no ISO and untested on real boards.
- Installation: if the boot volume carries `EFI/NANO/INSTALL`, the kernel asks over the serial port which empty disk (3 MiB or more) to write a GPT with the boot partition to, and asks for confirmation. The repository address goes in `EFI/NANO/REPO` and is kept; without a repository there is no disk driver and nothing is installed. Tested in QEMU with `virtio-blk`. No update or removal of modules on installed systems.
- UART, GIC and exit device addresses are those of `virt`, not read from the tree.
- A single CPU. No 32-bit ARM or ESP32.
