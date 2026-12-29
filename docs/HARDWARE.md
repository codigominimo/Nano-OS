# Nano Hardware

[Castellano](HARDWARE.es.md)

Inventory of what exists, feasibility matrix and plan of the driver subsystem. The architecture in section 3 is the goal and not all of it is built; section 4 gives the state of each stage.

Reading the tests: **QEMU** = tested in a virtual machine according to the repository's tests and documents; **never run** = the code exists and has never run against that hardware; **physical** = checked on a real machine.

## 1. Where we are

### Infrastructure

| Piece | Present | Missing |
|---|---|---|
| PCI | enumeration with bridges; BAR assignment on ARM64/RISC-V; MSI and MSI-X | PCIe extended space (256 bytes only) |
| USB | xHCI, UHCI, OHCI, EHCI, hubs | hot plugging; x86-64 only |
| ACPI | tables, I2C and SPI inventory, I2C controller bases filled by firmware (not validated) | AML interpreter, per-device power |
| Device tree | RAM, reservations, PCI, matrix keypad | general enumeration |
| I2C, SPI, GPIO | DesignWare I2C and SPI of Intel LPSS, matrix over PL061 | a common bus |
| SDIO | nothing | everything |
| Interrupts | timer; MSI and MSI-X (x86-64, ARM64, RISC-V with AIA), lines through IOAPIC or PIC (x86-64), GIC and PLIC; disks, wired and virtio-net, xHCI | lines 16-23 (need AML); virtio keyboard, mouse and display poll; untested on real hardware |
| DMA | each driver asks for frames and hands out physical addresses; with an IOMMU (VT-d, SMMUv3, RISC-V), a loadable driver only reaches its own | drivers built into the kernel see all RAM; AMD-Vi; untested on real hardware |
| Resources | `map_mmio` maps whatever is asked | assignment and conflict detection |
| Loadable drivers | signed PE or ELF, ABI 6 | provide disk, network and watchdog; register stop and interrupt; fully privileged |
| Manifests | name, version, kind, architectures, ABI, dependencies, `hardware` or `class`, identifiers, vendor, capabilities, limits and test status | no driver declares firmware |
| Repository and installer | signed catalog, download by detected hardware, HTTPS | firmware as a package |

### Existing drivers

| Driver | How it ships | x86-64 | ARM64 | RISC-V |
|---|---|---|---|---|
| virtio-blk, ahci, nvme, sdhci (SD and eMMC), virtio-scsi, pvscsi, megaraid, mptsas | loadable | QEMU | QEMU | QEMU |
| ide | loadable | QEMU | no | no |
| usb-storage | loadable | QEMU | never run | never run |
| hda (a beep only), i6300esb | loadable | QEMU | no | no |
| virtio-net, virtio-gpu, virtio-input, virtio-rng | in the kernel | QEMU | QEMU | QEMU |
| intel-net | in the kernel (loadable `intel-net-virt` outside x86-64) | QEMU (e1000, e1000e, igb) | QEMU (e1000, igb) | QEMU (e1000, igb) |
| realtek-net | in the kernel (loadable `realtek-net-virt` outside x86-64) | QEMU (rtl8139); gigabit never run | QEMU (rtl8139) | QEMU (rtl8139) |
| vmxnet3 | in the kernel (loadable `vmxnet3-virt` outside x86-64) | QEMU | QEMU | QEMU |
| pcnet, USB network (CDC-ECM, RNDIS) | in the kernel | QEMU | no (USB network never run) | no (USB network never run) |
| PS/2, USB HID, HID pointers | in the kernel | QEMU; physical USB keyboard on a laptop | QEMU (USB keyboard only) | QEMU (USB keyboard only) |
| UHCI, OHCI, EHCI, Apple SPI, classic Bluetooth | in the kernel | never run | no | no |
| I2C-HID | in the kernel | **not validated**: simulated controller only | no | no |
| GPIO matrix | in the kernel | no | never run | never run |
| GOP framebuffer | firmware | QEMU and physical | no | no |

In short: storage, USB and the Intel, Realtek and vmxnet3 cards are now portable; PCnet, which uses I/O ports, stays on x86-64.

## 2. Viability matrix

Viability: **A** public, standard specification; **B** enough documentation, but per model; **C** hard: proprietary firmware or partial documentation.

| Family | Viability | Effort | Notes |
|---|---|---|---|
| NVMe, AHCI, IDE, USB Mass Storage, SDHCI/eMMC | A | done; improvements | queues, interrupts, porting USB |
| xHCI, EHCI, OHCI, UHCI, HID | A | medium | done on x86-64; port and test physically |
| Intel and Realtek Ethernet | B | low | port; test gigabit physically |
| USB Audio, AC97 | A | medium | programs need an audio interface first |
| Intel HDA | A/B | medium-high | every codec has its quirks; laptops with a signed DSP are C |
| PS/2, I2C-HID, touchscreen, touchpad | A/B | medium | I2C-HID needs a physical test and better ACPI |
| ACPI (AML), PCIe | A | high | an AML interpreter unlocks laptops (power, GPIO, lid, battery) |
| I2C, SPI, GPIO | B | medium | per vendor's controller |
| SDIO | A | medium | needed by many tablets; builds on `sdhci` |
| Bluetooth | B | high | HCI is standard; most chips want firmware; no BLE |
| Wi-Fi | C | very high | one 802.11 and WPA2/WPA3 stack, plus a driver and firmware per chip |
| Framebuffer / GOP | A | done | works on any UEFI graphics, no acceleration |
| Intel Graphics | B | very high | public manuals; start with mode setting and an external screen |
| AMD Graphics | C | very high | partial documentation and mandatory firmware |
| NVIDIA Graphics | C | extreme | GSP firmware; GOP only in the medium term |

## 3. Proposed architecture

```
Buses (PCI, USB, ACPI, FDT, I2C, SPI, SDIO)   discover
        │
Device registry (nano-kernel)                 identifies, assigns resources, matches
        │  driver ABI
Drivers (linked or loaded)                    provide: disk, network, input, screen, audio, bus
        │
Kernel: disks, network, console, graphics
```

**Common identifier**, in manifests, catalog and console: `pci:8086:15be`, `pci-class:01.08.02`, `usb:0bda:8153`, `usb-class:03.01.01`, `acpi:PNP0C50`, `sdio:02d0:a9a6`, `fdt:arm,pl061`.

**Device**: identifier, parent, resources (MMIO, ports, interrupts, GPIO), state (free, claimed, failed, unsupported and why) and capabilities.

**Driver ABI**, extending `nano-driver`:

- `start`, `stop` and `remove`, so that what allows it can be removed;
- only its own device's resources, no free `map_mmio`;
- per-device `dma_alloc` and `dma_map`, so an IOMMU can enforce it later without changing drivers;
- interrupt registration, with polling as the fallback;
- firmware requested by name, signed and with its licence;
- disk, network, input, screen and audio interfaces.

**Manifest**: adds `vendor`, `firmware`, `capabilities`, `limits` and `tested = x86_64:qemu x86_64:hw`. An architecture without a `tested` entry is not advertised as supported.

**Security**: without an IOMMU there is no real isolation from DMA, so moving drivers into processes comes **after** it (VT-d, AMD-Vi, SMMUv3, RISC-V IOMMU). Until then: mandatory signatures, one owner per device, bounded resources and validation of what the hardware returns.

## 4. Stages

Each stage ends with host tests and QEMU tests on the three architectures, and a physical test when there is one.

| Stage | Deliverable | Main files |
|---|---|---|
| 1 | Device registry, common identifier, an `lshw` command showing what is unsupported | new `nano-kernel/src/device.rs`; `pci.rs`, `module.rs`, `catalog.rs`, `commands.rs`, `nano-boot/src/hardware.rs`, `nano-virt/src/devices.rs`, the `module.nmf` files |
| 2 | ABI 5: resources, DMA, life cycle, network and input interfaces | `nano-driver`, `nano-boot/src/loader.rs`, `nano-virt/src/repo.rs`, disk drivers |
| 3 | Move network and USB out of `nano-boot` into portable drivers | `nano-boot/src/modules/*`, `crates/modules/drivers/{network,usb}` |
| 4 | Interrupts: IOAPIC and MSI, GIC, PLIC | `nano-boot`, `nano-virt`, `acpi.rs`, `fdt.rs` |
| 5 | IOMMU | `nano-kernel`, both platforms |
| 6 | Laptops and tablets: AML, physical I2C-HID, SDIO, audio | according to each machine's inventory |
| 7 | Wi-Fi for a first documented chip, over a common stack | after stages 2, 4 and 6 |

Stage 1 is done: `lshw` lists every PCI device with its driver (`-v` adds BAR addresses and the interrupt line), and USB, I2C and SPI devices without one. Manifests carry `pci:` and `pci-class:` identifiers and, for drivers, `vendor`, `capabilities`, `limits` and `tested`; `firmware` is accepted but no driver needs it yet. Catalogs with these fields cannot be read by earlier versions. Not done: BAR sizes and conflict detection (they come with stage 2).

Stage 2: a loadable driver can only map its own device's BARs and write its own configuration; `lshw -v` shows the DMA memory each one asked for. Driver interface 5 adds: a call before power-off or reboot (NVMe and the 6300ESB watchdog), after which the kernel takes DMA away; removal at run time with `rmmod`, refused if the driver holds a disk or a network in use; handing over network cards; interrupt registration (tested only with `edu`, a QEMU test device); and requests for signed firmware from the medium (no driver uses it yet, and nothing is downloaded from the repository). xHCI lives in `nano-driver` and is linked into both kernels.

Pending: there is no per-device DMA API; and on ARM64 and RISC-V, USB disks and USB network are wired up but never run. Without an IOMMU, none of this stops a device from reaching memory it was not given.

Stage 3: the network cards live in `nano-driver`; on ARM64 and RISC-V they are loadable drivers carried on the installation medium (`intel-net-virt`, `realtek-net-virt`, `vmxnet3-virt`), tested in QEMU by serving a web site. x86-64 still links them in, since it needs them to download. `cargo xtask nics` runs only these tests.

Stage 4: driver interface 6 adds `wait`, which sleeps until the next interrupt. NVMe, AHCI, IDE, virtio-blk, virtio-scsi, PVSCSI, LSI (mptsas), MegaRAID, SD/eMMC and the xHCI controller wait this way; network cards signal on receive, to wake the kernel. x86-64 uses MSI or MSI-X and otherwise the ISA line through the IOAPIC (or the PIC without one); ARM64, MSI and MSI-X through GICv2m or INTx; RISC-V, INTx through the PLIC or, with `aia=aplic-imsic`, APLIC and IMSIC. Tested in QEMU (`cargo xtask disks`, `nics`, `irqs`). `irqs` checks delivery for NVMe, AHCI and virtio-blk; `disks`, for virtio-scsi, PVSCSI, mptsas and MegaRAID on x86-64. SD delivery was confirmed once by forcing the wait, since the emulated card answers instantly. No test checks delivery to IDE, the network cards or xHCI: only that they keep working. The kernel is still single-threaded. Never tried on real hardware.

Stage 5: with an IOMMU (VT-d on x86-64, SMMUv3 on ARM64, the RISC-V one), a loadable driver only reaches by DMA the frames it asks for; the first frame takes everything else away. Drivers built into the kernel and devices without a driver still see all RAM, and there is no interrupt remapping. Tested in QEMU with `cargo xtask disks`: every loadable disk is repeated confined, with no rejected accesses (virtio-scsi only on ARM64 and RISC-V, and without `iommu_platform`, so it bypasses the IOMMU). On RISC-V, QEMU 11.1 requires the U bit in intermediate table entries, which the specification reserves: it is set, and strict hardware could fault. The SMMU and the RISC-V IOMMU only cover bus 0. No AMD-Vi, and never tried on real hardware.

Stage 6, **written and not validated** (no machine has run it): when the firmware fills an I2C controller base in `_CRS`, that copy is followed without running AML (the shape used by Intel reference firmware); I2C-HID touch screens and keyboards now do the reset the specification requires and try more descriptor registers; Kionix accelerometers give one reading at boot (`NANO i2c.acceleration`); and boot says so when no bus or device answers. Tested only against a simulated controller. Left out: a full AML interpreter (interrupts, per-device power and other ways of computing the base), the AXP288 battery (it shares a bus with the processor and a mistake can hang the machine), sound through Intel SST (signed vendor firmware) and SDIO (nothing uses it until there is Wi-Fi on that bus).

## 5. For real hardware

What gets picked from stage 6 on depends on the machine. From Linux, on the test laptop:

```
lspci -nn
lsusb
ls /sys/bus/sdio/devices /sys/bus/i2c/devices /sys/bus/acpi/devices
```


lspci -nn
