# Updates with rollback

**English** · [Castellano](KERNEL-UPDATE.es.md)

Scope: x86-64. `update` brings drivers, modules and kernel, writes them to the spare system and rolls back if it fails.

## Idea

The disk holds **two complete systems**. The one not in use is always the one updated, and the change only becomes permanent when the new one boots well. They are complete (kernel, drivers, modules and catalog) because an old kernel need not understand new modules.

| Partition | Contents | Written by |
|---|---|---|
| ESP, 1 MiB | minimal loader and `STATE` | the loader and the confirmation |
| system A | a volume with kernel and packages | the update, if B is in use |
| system B | the same | the update, if A is in use |

The **loader** is a small UEFI application of our own, like `nano-efi`. It is never updated: it reads `STATE`, picks a system and starts its `BOOTX64.EFI` through its partition's path, so the kernel finds its files as usual.

`STATE` is one sector: permanent system, candidate (or none), whether the candidate has been tried, and a checksum.

## Sequence

1. `update` writes the whole spare system and reads it back.
2. It writes "candidate = B, untried" into `STATE`.
3. The loader marks it "tried" **before** starting B.
4. B loads its drivers, checks that it can write to its disk and writes "permanent = B".
5. If B does not reach step 4, the next boot goes back to A.

## Failures

| Failure | Result |
|---|---|
| Power cut while writing the spare system | the permanent one boots |
| Power cut while writing `STATE` | one sector: the previous value stays; if the checksum does not match, A boots |
| The candidate panics | it reboots by itself and goes back to the permanent one |
| The candidate hangs | **reboot by hand**; then it goes back to the permanent one |
| The candidate boots but a program fails | **no rollback**: the confirmation only covers booting |
| Fault in the loader | the disk does not boot; that is why it is minimal and never updated |

## Changes it took

- A new loader (`crates/nano-loader`).
- Installation with three partitions; before there was one.
- The kernel in the repository, as a signed, versioned package with the same rule against older versions.
- Confirmation at boot and reboot on panic.
- Tests in QEMU: successful update, candidate that panics, unconfirmed candidate. A power cut in the middle of writing has no test of its own.

## Limits

- Disks installed earlier **have to be reinstalled** to get rollback: the partitioning changes.
- It does not protect against a faulty disk or the loader.
- The firmware has only been tested in QEMU (OVMF). Booting from a second partition may behave differently on a real PC.
- Without Secure Boot the loader does not verify signatures; they are verified on download.

## Phases

1. **Done:** loader (`crates/nano-loader`) and three-partition disk.
2. **Done:** `update` to the spare system, with a single trial, confirmation, reboot on panic and rollback.
3. **Done:** the repository publishes `kernel.npk`, signed and versioned; older ones are rejected. If its ABIs differ from the installation medium's, it fails with `NewerMedium`: build a new medium. On disks without the loader the kernel does not change.

Confirmation happens after loading drivers and requesting the network, before the programs. Disks installed with the phase 1 loader are updated without a trial, as before.
