# Phase 1 report (2026-12-25)

**English** · [Castellano](PHASE-1.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Environment

Windows 11, AMD Ryzen 7 3750H, Rust 1.100.1, QEMU 11.1.0 (TCG emulation, `q35` machine, 256 MiB, no network).

## Acceptance and regression — `cargo xtask test`

| Test | Checks | Result |
|---|---|---|
| 6 kernel unit tests | boot contract, statistics, allocator | passed |
| 3 image unit tests | FAT12 chain, limit, El Torito catalog, determinism | passed |
| QEMU `nano` | boot, breakpoint, memory, frames, `READY`, exit 33 | passed |
| QEMU `nano-selftest-panic` | a panic is reported and fails (exit 35) | passed |
| QEMU `nano-selftest-fault` | `ud2` reaches the handler as vector 6 (exit 35) | passed |

Clippy with `-D warnings` on the host and boot crates.

## Measurements — `cargo xtask measure` (5 boots)

| Metric | Value |
|---|---|
| EFI executable | 25,088 bytes |
| ISO | 75,776 bytes |
| Kernel image in RAM (includes 64 KiB stack) | 140 KiB |
| RAM described by the firmware | 255,756 KiB |
| Free immediately | 215,320 KiB |
| Reclaimable from firmware (phase 2) | 40,296 KiB |
| From launching QEMU to `READY` | median 3,222 ms (3,071–3,820) |
| From `efi_main` to `READY` (TSC) | median 14.8 ms (14.1–15.7) |
| Incremental cost per module | not applicable: no modules yet |

Total time is dominated by QEMU and the firmware. Kernel time uses a TSC calibrated with `Stall` and includes 10 ms of that calibration and serial output. These are not real hardware figures.

Reproducibility: two builds separated by `cargo clean`, on the same machine and path, gave identical ISOs (SHA-256).

## Limitations

- Not tested on real hardware or other firmware. No Secure Boot.
- The ISO is not hybrid: copied as is to USB it may not boot.
- The firmware's page tables are used; boot memory is not reclaimed yet.
- No separate double-fault stack: overflowing the stack resets the machine.
- External interrupts disabled; a single CPU.
