# Roadmap

**English** · [Castellano](ROADMAP.es.md)

## Road to 1.0

Milestones go in order, without dates. Each one is closed only when it meets its criterion.

| Milestone | Goal | Includes | Done when |
|---|---|---|---|
| **0.3** | Working console | text editor; shell with wildcards, `;`, `&&`, variables and scripts; `ñ` and accents; process and service control; everyday commands | booted from the live medium on a laptop, one edits a file, writes a script and leaves a service running without leaving Nano OS |
| **0.4** | Live with installer | a single medium that boots to the console and installs without a network, choosing the disk and confirming before erasing; own keys | from the live medium it installs on an empty disk, and the installed system boots without the medium or a network |
| **0.5** | Real hardware | disk, keyboard and screen on physical machines; fix what fails | installed from the live medium on at least one physical machine, it boots and meets the 0.3 criterion |
| **1.0** | Stable console, x86-64 | frozen disk formats, compatible updates, complete documentation | all tests pass, it runs several days without failures and updating from 0.4 loses no data |

## After 1.0

No order or dates yet.

| Goal | Includes |
|---|---|
| Usable wired server | HTTPS in the web server, SSH, DHCP renewal, congestion control |
| Trusted boot | Secure Boot with own keys, TPM, log anchor tested on hardware |
| Third-party applications | signed remote catalog, dependencies between packages, package resources, network and randomness for applications, IPC |
| Desktop | windows, login, laptops (stage 6), sound, Wi-Fi (stage 7) |
| ARM64 and RISC-V on a par | Nano Security, screen and keyboard for applications, test on a real board |

- **Console before anything else:** 1.0 is a console system that can be tried live and installed.
- **No Secure Boot in 1.0:** it has to be turned off in the machine's firmware.
- **x86-64 until 1.0:** ARM64 and RISC-V keep compiling and are completed afterwards.
- The existing desktop is kept, but does not hold 1.0 back.
- **Outside 1.0:** more AI, the `gaming` profile and 32 bits.

## Phases

Each phase delivers code, tests, regression of the previous ones and a report in `reports/`.

| Phase | Deliverable | Acceptance |
|---|---|---|
| 1 ✅ | UEFI ISO, serial, exceptions, memory map | `cargo xtask test` |
| 2 ✅ | Own page tables, allocator with freeing, heap, double-fault stack, timer | Reclaims firmware memory; a stack overflow is reported without reset |
| 3 ✅ | ACPI and PCI: hardware inventory | The inventory matches the devices configured in QEMU |
| 4 ✅ | Manifests, resolver and manager with statically linked modules; first driver (virtio-rng) | Loads only if the device exists; conflicts and cycles rejected |
| 5 ✅ | Core: processes, system calls, IPC, initrd | Two isolated processes communicate; a fault does not bring down the kernel |
| 6 ✅ | virtio-blk, installer, signed local packages | Installs on an empty disk and boots without the ISO; altered package rejected |
| 7 ✅ | virtio-net and first demonstrable macromodule: Server (static HTTP) | Request from the host; uninstalling keeps what is shared |
| 8 ✅ | Software desktop (framebuffer) | Window and input in QEMU |
| 9 ✅ | AI: GGUF and inference with a small model | Measured memory budget, no specific models promised |
| 10 ✅ | ARM64 and RISC-V | The same basic battery on both |

Pending for installation, with no phase assigned: dependencies between packages.

Run-time loadable modules are decided after phase 5, with cost data.

## After the phases

| Deliverable | State |
|---|---|
| Application SDK and `.nano` packages | done; application signatures on x86-64 (on ARM64 and RISC-V pending); remote application catalog pending |
| [Console](CONSOLE.md): line editing, file and text commands, pipes, hardware and network commands | done; `cargo xtask console` passes on x86-64, ARM64 and RISC-V |
| Users and file permissions | done; verified in QEMU on x86-64, ARM64 and RISC-V |
| Reading, writing, deleting and creating files from applications (ABI 3) | done; verified in QEMU on all three |
| Data partition on installed systems, exFAT (default), FAT32, NTFS or ext4; the installer can erase a used disk | done; verified in QEMU on all three |
| No fixed limits on program image, display and stack | done; verified in QEMU on all three |
| Reading files piece by piece from applications (FAT32, exFAT, NTFS, ext4) | done; verified on host and QEMU |
| Appending and copying files piece by piece, on all four formats | done; verified on host and QEMU |
| Installing and running packages without loading them whole | done; verified on host and QEMU |
| Programs loaded page by page; they need not fit in memory | done; eviction verified on host, loading in QEMU |
| Dynamic memory for applications (ABI 4) | done; verified on host and QEMU on all three |
| No CPU time limit for console applications; `Ctrl+C` stops them | done; verified on host and QEMU on all three |
| Screen, keyboard, mouse and clock for applications (ABI 5) | done on x86-64; pending on ARM64 and RISC-V |
| [Nano Security](SECURITY.md), phases 0 to 6: capabilities, audit, firewall, signed applications, quotas, intrusion blocking, web server and secrets vault | done on x86-64, verified on host and QEMU; ARM64 and RISC-V only partly |

What is pending is spread across the milestones of the [road to 1.0](#road-to-10).

The driver subsystem has its inventory and stages in [Nano Hardware](HARDWARE.md):

| Stage | Status |
|---|---|
| 1 to 3: registry, driver ABI, portable network and USB | done, tested in QEMU |
| 4: interrupts | done, tested in QEMU |
| 5: IOMMU | done, tested in QEMU |
| 6: laptops and tablets | partly written, **not validated** on any machine |
| 7: Wi-Fi | pending |
