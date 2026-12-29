# Phase 4 report (2026-12-25)

**English** · [Castellano](PHASE-4.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Environment

Same as [phase 1](PHASE-1.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, no network).

## Delivered

- Manifests (identity, version, architectures, type, dependencies, versioned capabilities, conflicts, hardware, maximum RAM, activation).
- Resolver: dependencies first, highest compatible version, shared components only once; rejects cycles, conflicts, ambiguity, absences and wrong architecture.
- Manager: loads only what the hardware asks for; a failure affects that module and its dependents, not the boot. Lists devices without a driver.
- Two modules: `virtio-pci` (shared transport) and `virtio-rng` (entropy, by polling).
- MMIO mapping without cache or execution.
- `__chkstk`: functions with more than 4 KiB of locals now link (a limitation of phases 2 and 3), probing the stack page by page.

## Acceptance and regression — `cargo xtask test`

31 kernel unit tests (6 new for modules, 2 for virtio) and 3 image tests passed. The 9 images of [phase 2](PHASE-2.md) still pass.

| Machine | Checks | Result |
|---|---|---|
| stock `q35` | no module is loaded | passed |
| two virtio-rng (one behind a PCIe bridge) | transport and driver are loaded; the driver gets entropy from both | passed |
| virtio-rng with legacy interface only | the driver fails, the device stays unclaimed and the system boots | passed |

Conflicts and cycles are tested on the host: no real modules cause them. The three machines also check the phase 3 PCI inventory and that no module exceeds its declared RAM.

## Measurements — `cargo xtask measure` (5 boots, stock `q35`)

| Metric | Phase 3 | Phase 4 |
|---|---|---|
| EFI executable (bytes) | 43,520 | 72,192 |
| ISO (bytes) | 94,208 | 122,880 |
| Kernel image in RAM (KiB) | 188 | 216 |
| Free when boot ends (KiB) | 254,604 | 254,576 |
| `efi_main` to `READY`, median (ms) | 34.3 | 37.5 (35.9–38.7) |
| QEMU to `READY`, median (ms) | 3,364 | 3,276 (3,149–3,817) |

### Incremental cost per module

With two virtio-rng present:

| Module | RAM on activation | Declared |
|---|---|---|
| `virtio-pci` | 0 bytes | 0 KiB |
| `virtio-rng` | 24,800 bytes | 32 KiB |

A single boot of that machine (with an earlier version that only changed the declared RAM) took 52.9 ms from `efi_main` to `READY`. The RAM measurement does not include code: modules are linked into the image and occupy it even if not loaded. How the 28,672 bytes added to the EFI split between pieces was not separated.

The first declaration of `virtio-rng` (16 KiB) was false: it did not count the page tables of its MMIO. The budget test was added to catch that.

Reproducibility: two builds separated by `cargo clean` gave the same ISO (SHA-256).

## Limitations

- Not tested on real hardware.
- No run-time code loading or hot unloading; to be decided after phase 5.
- Manifests are Rust constants; the serialized format and signature come with packages (phase 6).
- The driver only checks that it gets data at boot: no other component consumes it yet.
- virtio 1.0 only; no interrupts or IOMMU.
- A module that fails halfway does not release what it had reserved.
