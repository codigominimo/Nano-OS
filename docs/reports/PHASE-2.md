# Phase 2 report (2026-12-25)

**English** · [Castellano](PHASE-2.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Environment

Same as [phase 1](PHASE-1.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, no network).

## Delivered

- Frame allocator with freeing (one bit per frame) that rejects double frees.
- Own identity page tables: null page and guard pages unmapped; read-only code; non-executable data.
- Reclaiming of the firmware's boot memory.
- 256 KiB heap (`alloc`).
- TSS and a separate stack for double faults.
- 100 Hz timer (PIT and 8259 PIC).

## Acceptance and regression — `cargo xtask test`

17 kernel unit tests and 3 image tests passed. QEMU images:

| Test | Checks | Result |
|---|---|---|
| `nano` | full boot, pages, reclaiming, frames, heap, one tick, exit 33 | passed |
| `nano-selftest-panic` | a panic is reported (exit 35) | passed |
| `nano-selftest-fault` | `ud2` arrives as vector 6 | passed |
| `nano-selftest-null` | reading address 0 fails (vector 14, error 0x0) | passed |
| `nano-selftest-write-code` | writing over code fails (error 0x3) | passed |
| `nano-selftest-exec-data` | executing data fails (error 0x11) | passed |
| `nano-selftest-overflow` | stack overflow is reported as a double fault, without reset | passed |
| `nano-selftest-memory` | fills and frees every free frame, reclaimed ones included; the heap rejects an impossible allocation | passed |
| `nano-selftest-timer` | 50 ticks match the TSC (±20 %) | passed |

Clippy with `-D warnings` on the host and boot crates.

## Measurements — `cargo xtask measure` (5 boots)

| Metric | Phase 1 | Phase 2 |
|---|---|---|
| EFI executable (bytes) | 25,088 | 32,768 |
| ISO (bytes) | 75,776 | 83,968 |
| Kernel image in RAM (KiB) | 140 | 176 |
| Free when boot ends (KiB) | 215,320 ¹ | 254,616 |
| `efi_main` to `READY`, median (ms) | 14.8 | 30.1 (29.6–32.3) |
| QEMU to `READY`, median (ms) | 3,222 | 3,123 (2,890–3,222) |

¹ Free according to the firmware map; phase 1 reserved nothing else.

RAM cost of phase 2: 256 KiB heap, 60 KiB page tables, 8 KiB frame map. Memory reclaimed from firmware: 40,296 KiB.

Kernel boot takes about 15 ms longer. The expected main cause is waiting for the first pair of ticks (10 to 20 ms); it was not measured separately.

Reproducibility: two builds separated by `cargo clean` gave the same ISO (SHA-256).

## Limitations

- Not tested on real hardware or other firmware.
- The timer uses PIT and PIC; APIC waits until there is a hardware inventory. Interrupts are only enabled while the kernel waits for ticks.
- The heap is fixed (256 KiB) and does not grow.
- The tables can only map: no unmapping or permission changes yet.
- UEFI runtime services cannot be called: their code is left without execute permission.
- A function with more than 4 KiB of locals does not link (`__chkstk` missing).
- A single CPU.
