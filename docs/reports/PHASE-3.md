# Phase 3 report (2026-12-25)

**English** · [Castellano](PHASE-3.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Environment

Same as [phase 1](PHASE-1.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, no network).

## Delivered

- ACPI reading (RSDP, XSDT/RSDT) with checksum and range validation; CPUs and IOAPIC come from the MADT, the ECAM window from the MCFG.
- PCI enumeration through ports 0xCF8/0xCFC, following bridges.
- Missing or faulty ACPI is reported and does not prevent booting.

## Acceptance and regression — `cargo xtask test`

23 kernel unit tests (4 new for ACPI, 2 for PCI) and 3 image tests passed. The 9 images of [phase 2](PHASE-2.md) still pass.

Inventory, with exact comparison of the PCI list:

| Machine | CPUs | PCI devices | Result |
|---|---|---|---|
| stock `q35` | 1 | 5 | passed |
| `-smp 4`, one virtio-rng on bus 0 and another behind a PCIe port | 4 | 8 (one on bus 1) | passed |

Clippy with `-D warnings` on the host and boot crates.

## Measurements — `cargo xtask measure` (5 boots)

| Metric | Phase 2 | Phase 3 |
|---|---|---|
| EFI executable (bytes) | 32,768 | 43,520 |
| ISO (bytes) | 83,968 | 94,208 |
| Kernel image in RAM (KiB) | 176 | 188 |
| Free when boot ends (KiB) | 254,616 | 254,604 |
| `efi_main` to `READY`, median (ms) | 30.1 | 34.3 (34.2–37.2) |
| QEMU to `READY`, median (ms) | 3,123 | 3,364 (3,220–3,530) |

The inventory prints about 25 more lines on the serial port; how much of the added time is that and how much is the scan was not separated.

Reproducibility: two builds separated by `cargo clean` gave the same ISO (SHA-256).

## Limitations

- Not tested on real hardware.
- Only ACPI tables in reserved memory below 4 GiB are read.
- PCI: identity and class only. BARs, capabilities and interrupts are not read.
- Only the tree hanging from bus 0 is seen; a second root bridge would be left out.
- The ECAM is reported but not used, so there is no access to extended PCIe configuration.
- Non-PCI devices are not detected (USB, serial port, PS/2 keyboard).
- No drivers yet: no device is used through this inventory.
