# Phase 5 report (2026-12-25)

**English** · [Castellano](PHASE-5.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Environment

Same as [phase 1](PHASE-1.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, no network).

## Delivered

- Ring 3 processes, each with its own address space; the kernel is inaccessible from them.
- Round-robin scheduler with timer preemption.
- Six versioned system calls (`crates/nano-abi`): version, exit, write, yield, send and receive. User pointers are checked page by page.
- Messages of up to 64 bytes between processes, with a mailbox of 4.
- User programs in Rust (`crates/nano-user`), as fixed-base PE.
- Own initrd, read by UEFI from `EFI\NANO\INITRD`.

## Acceptance and regression — `cargo xtask test`

39 kernel unit tests and 4 image tests passed. The images of [phase 2](PHASE-2.md) and the machines of [phase 4](PHASE-4.md) still pass.

| Initrd | Checks | Result |
|---|---|---|
| normal (`echo`, `reader`, `client`) | two processes exchange messages while a third one fails; no memory is lost | passed |
| hostile (plus `porter`, `spinner`, `prober`) | reading the kernel, using an I/O port, not yielding the CPU and passing invalid pointers do not affect the rest | passed |
| damaged | it is rejected and the system boots | passed |
| absent | the system boots | passed |

Clippy with `-D warnings` on every crate.

## Measurements — `cargo xtask measure` (5 boots, stock `q35`)

| Metric | Phase 4 | Phase 5 |
|---|---|---|
| EFI executable (bytes) | 72,192 | 81,408 |
| Initrd (bytes, three programs) | — | 7,764 |
| ISO (bytes) | 122,880 | 141,312 |
| Kernel image in RAM (KiB) | 216 | 260 |
| Free when boot ends (KiB) | 254,576 | 254,524 |
| `efi_main` to `READY`, median (ms) | 37.5 | 53.9 (50.1–59.4) |
| QEMU to `READY`, median (ms) | 3,276 | 3,604 (3,238–3,660) |

Boot time now includes running the three test programs.

Reproducibility: two builds separated by `cargo clean` gave the same ISO (SHA-256).

## Limitations

- Not tested on real hardware.
- Processes only run during boot; when none can progress, the system moves on and stops. No process creation at run time.
- Each process has 1 s of CPU: fine for the demonstration, not for services.
- Any process can send to any other, identified by number. No permissions or service names.
- A dead process's memory is freed when all have finished.
- One CPU; the kernel is not preemptible. No SMEP, SMAP or ASLR.
- Drivers are still in the kernel.

## Pending decision

The roadmap left loadable modules to be decided now. Proposal: do not load code into the kernel; when a driver must be unloaded or updated, run it as a process. That requires giving processes controlled access to MMIO, DMA and interrupts, which does not exist today.
