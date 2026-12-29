# Phase 6 — disk, installer and signed packages

**English** · [Castellano](PHASE-6.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Delivered

- `virtio-blk` driver as a module (only activated if there is a disk).
- virtio transport with multi-descriptor requests and reading of device configuration.
- FAT12 (`fat`), GPT and installation (`install`) and signed packages (`package`) in `nano-kernel`, without `unsafe` and tested on the host.
- The installer copies kernel and packages to an EFI partition, reads back every write and writes the tables last.
- `cargo xtask installer` generates `build/nano-install.iso`.

## Tests run (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test`: exit code 0. 46 kernel unit tests and 3 of `xtask`; the images of earlier phases; and these new ones:

| Test | Checks |
|---|---|
| `install::to-empty-disk` | Installs on a zeroed 16 MiB disk |
| `install::boots-from-disk` | Boots without the ISO and runs the installed programs |
| `install::keeps-a-used-disk` | A disk with data stays identical byte for byte |
| `install::rejects-altered-package` | An altered bundle writes nothing to disk |
| `install::without-disk` | Without a disk, reports and carries on |
| `install::runs-only-signed-programs` | The altered package does not run; the intact ones do |

`cargo clippy -- -D warnings` (host and UEFI): no warnings.

## Measurements

| Measure | Phase 5 | Phase 6 |
|---|---|---|
| EFI (bytes) | 81,408 | 129,024 |
| ISO (bytes) | 141,312 | 188,416 |
| Kernel image in RAM (KiB) | 260 | 304 |
| Free RAM at the end (KiB) | 254,524 | 254,480 |
| `boot.kernel_us` (median) | 53,942 | 54,941 |

The EFI growth (+47,616 bytes) covers the whole phase; how much is cryptography was not separated. Identical ISO after `cargo clean` (SHA-256 `D35F0BFD…F0E33C`), with the same key.

## External dependency

`ed25519-dalek` 3.0.0 (BSD-3-Clause), without optional features, with `curve25519-dalek` 5.1.0 in its scalar version. It pulls about twenty build and run dependencies; versions are pinned in `Cargo.lock`. Not writing cryptography by hand justifies the exception.

**Audit:** the known one is Quarkslab's (2019), on old versions and with `ed25519-dalek` reviewed only marginally. There is no known audit of version 3.0.0.

## Limits

- The default key is a development one and its seed is in the code: anyone can sign with it. For another, `NANO_SIGNING_KEY` (32 bytes).
- No Secure Boot: kernel and initrd are not signed. The signature protects packages, not against someone who can replace the kernel.
- The installer does not ask for confirmation: it uses the first virtio disk it considers empty.
- "Empty" means first and last MiB zeroed; data only inside the disk is not detected.
- If installation is cut halfway, the disk is left without a partition table; there is no resume.
- **Not done:** update and rollback, dependencies and versions between packages, macromodules, online repositories and on-disk record of unsupported hardware.
- Packages are user programs, not kernel modules.
- virtio-blk and QEMU only; it does not boot installed on SATA or NVMe disks. Not tested on real hardware.
