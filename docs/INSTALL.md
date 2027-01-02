# Modular installation

**English** · [Castellano](INSTALL.es.md)

The base ISO opens the installer directly. The installed system boots from disk and needs no network.

## Reproducing the cycle in QEMU

```powershell
cargo xtask run
```

It generates the repository in `build/repo`, serves it at `127.0.0.1:8000`, creates `build/nano.img` if missing (16 MiB) and opens the ISO in a window. You can type in the window or in the terminal:

1. `server` when asked what to install.
2. `0` as the target disk and `YES` to confirm (`SI` if built with `NANO_LANG=es`).
3. Enter to reboot: QEMU closes.

To boot the installed disk, without ISO or network:

```powershell
cargo xtask boot
```

With `server` and no network card, `httpd` reports `no network` and the boot finishes. The installer does not write to a disk that holds data: delete `build/nano.img` to repeat.

The same cycle, automated and also serving HTTP from the disk, is in the `setup::` tests of `cargo xtask test`.

Separately: `cargo xtask build` leaves `build/nano-setup.iso`, which looks for the repository at `10.0.2.2:8000` (the host as seen from QEMU), and `cargo xtask repo` serves it.

On Windows you can also use `.\script\qemu.ps1` (installer) and `.\script\qemu.ps1 -Instalado` (installed disk, in a window). `-DiscoNuevo` wipes the disk first. `-Disco build\nano.qcow2` uses another disk, in qcow2 format.

## Network

At boot, address, mask, gateway and DNS are requested over DHCP, both in the installer and in the installed system. The repository can be given by name or by address:

```powershell
cargo xtask build repo.example:8000
```

Name resolution is tested with a fake DNS and by hand in QEMU; `cargo xtask test` only checks the case of a name that does not exist, so as not to depend on the Internet. `cargo xtask repo` listens on this machine only; with `--lan`, on the whole local network.

## HTTPS

The repository is only reached over TLS 1.3 (`TLS_AES_128_GCM_SHA256`, key exchange on P-256). There is no plain HTTP. The kernel does not read certificates: it requires the server to prove it holds the private key whose public half was fixed at build time (`NANO_TLS_KEY`, a 32-byte file with a P-256 key; without it, a public development key). Changing the key means building new media.

`cargo xtask repo` is the development server; its TLS provider (`rustls-rustcrypto`) declares itself unfit for production. For a real deployment, put a server such as Caddy or nginx in front with your key, offering TLS 1.3 and ECDSA P-256.

TLS needs real randomness: RDRAND on the processor or a `virtio-rng` device. With neither, the download fails with `NoEntropy` (`no randomness source` on ARM64 and RISC-V). `cargo xtask` starts QEMU with RDRAND on x86-64; on ARM64 and RISC-V add `-device virtio-rng-pci`.

## ARM64 and RISC-V

This generates a disk that boots over UEFI and opens an installer **on the serial port**: it lists the disks, asks for the number, the [format of the data partition](#data-partition) and then `YES`. A disk with data is only erased if you type `ERASE`, and without an answer the boot keeps waiting. The address is the repository's as seen from the machine (`10.0.2.2` from QEMU), and must be IPv4:

```powershell
cargo xtask virt arm64 media 10.0.2.2:8000
```

```powershell
cargo xtask repo
```

The disk is left in `build/nano-setup-arm64.img` (with `riscv64`, in `build/nano-setup-riscv64.img`). The repository is needed to install and on every later boot. Tested only on QEMU's `virt` machines with `acpi=off`, with virtio disk and network for the installer.

## Trying it on a real PC

Installation has been tried on one machine: a Medion tablet (Intel Atom Cherry Trail) with a 32 GB eMMC declared in ACPI, installing `core` from the live image; it reboots from the eMMC. You need an x86-64 PC with UEFI and **Secure Boot disabled**, wired network (Intel or Realtek) to the same router as this machine, and a USB stick to boot from.

1. Generate the files with this machine's address on the local network (the one shown by `ipconfig`):

   ```powershell
   cargo xtask build 192.168.1.10:8000
   ```

2. Copy the **contents** of `build/usb` (the `EFI` folder) to the root of a FAT32 USB stick. No need to format it or write the ISO. `cargo xtask build` and `run` regenerate that folder.
3. Serve the repository and leave the command running. If Windows asks, allow access on private networks only:

   ```powershell
   cargo xtask repo --lan
   ```

4. Boot the PC from the stick (firmware boot menu, UEFI entry), preferably without USB hubs in between (they have only been tested in QEMU).

**First test, writing nothing:** get to the disk list and power off before confirming. Note which network, keyboard and disks show up.

**Installing:** use another USB stick as the target. An empty disk (start and end zeroed) only asks for `YES`; a disk with data says so and asks you to type `ERASE`, which **loses everything on it**; check the number carefully.

The system writes no log to disk: if something fails, take a photo of the screen. Boot messages (panics and exceptions included) appear there, and the installer lists the PCI IDs of disks, network and USB. Whatever happens before jumping to the kernel, or between activating its page tables and mapping the screen, is not visible. On installed systems, programs take over the screen afterwards.

## Updating an installed system

Boot the installation medium with network and repository and, where it asks what to install, type `update`. It downloads the versions in the signed catalog for the drivers and modules already chosen, and asks for `YES` before writing. If nothing changed it does not write, and it rejects versions older than the installed ones (`Downgrade`).

- **The kernel** is also updated from the repository, only on disks with the loader. On `NewerMedium`, build a new installation medium.
- The new version is written aside and **tried on the next boot**: if it is not confirmed, the previous one comes back (see [rollback](KERNEL-UPDATE.md)). If it hangs, reboot by hand. On disks without the loader it is replaced in place and a power cut can leave them unbootable.
- Disks installed before this feature have no spare room in the partition: if the new version is larger, it fails with `TooSmall` and you have to reinstall.
- x86-64 only.

## Modules and macromodules

Each module declares its data in `crates/modules/<name>/module.nmf`; drivers, in `crates/modules/drivers/<area>/<name>/`:

```
[module]
name = httpd
version = 0.1.0
kind = service          # service or driver
arch = x86_64
abi = 4                 # system calls, or driver interface
delivery = package       # driver from the repository; if missing, it is in the ISO
depends = logger>=0.1.0
hardware = 1af4:1041    # drivers only: PCI vendor:device
class = 01.06.01        # or class.subclass.interface, for standards
```

A macromodule (`crates/macro-modules/<name>.nmm`) only lists modules:

```
[macro]
name = server
modules = httpd
session = console       # what the system opens: console or desktop
```

Service code is still in `crates/nano-user/src/bin`. A driver included in the ISO lives in `crates/nano-boot/src/modules`, and the version and dependencies in its manifest must match the kernel's; a repository driver has its own crate next to the manifest.

The catalog is the union of the manifests, signed. The installer adds the drivers for the detected hardware, resolves dependencies (each module once) and downloads only the packages the medium does not carry. It checks the signature of the catalog and of each package, and that name and version are the requested ones.

## Repository drivers

A repository driver is a relocatable PE signed as a driver package (a program cannot pass as one). It talks to the kernel through the versioned interface in `crates/nano-driver`, not through the Rust ABI.

After reading the catalog, the installer picks those requested by the detected devices, takes them from the medium or downloads them, checks signature, name and version and loads them before enumerating disks. On installation it copies them to `EFI/NANO/DRIVERS`; on every boot the UEFI firmware reads them, so the disk driver need not be in the kernel.

They run fully privileged: a fault in one halts the system. With an IOMMU, their DMA is limited to the memory they ask for. Their code can be written through the identity map.

| Driver | For | Tested on |
| --- | --- | --- |
| `virtio-blk` | virtual machine disks | QEMU |
| `ahci` | SATA disks | QEMU |
| `nvme` | NVMe SSDs (first namespace, 512-byte blocks) | QEMU |
| `sdhci` | SD and eMMC cards on SDHCI controllers, on PCI or declared in ACPI (first slot; booting from them depends on the firmware) | QEMU; eMMC through ACPI on a Medion tablet |
| `ufs` | UFS storage on PCI; with 4 KiB blocks the firmware will not boot what is installed | QEMU |
| `usb-storage` | USB disks and sticks (plugged in at power-on into an xHCI port or a hub; 512-byte sectors, up to 2 TiB) | QEMU |
| `virtio-scsi` | virtual machine and cloud disks | QEMU |
| `ide` | IDE/PATA disks and SATA in legacy mode, by PIO (slow; x86-64 only) | QEMU |
| `pvscsi` | VMware paravirtual disks | QEMU (its firmware cannot boot from them) |
| `megaraid` | LSI MegaRAID SAS 1078 and 2108 logical disks | QEMU (its firmware cannot boot from them) |
| `mptsas` | LSI SAS 1064 and 1068 | QEMU (its firmware cannot boot from them) |
| `i6300esb` | Intel 6300ESB watchdog: reboots the machine if the kernel stops responding for about 20 s while programs run (x86-64 only) | QEMU: `i6300esb` |
| `hda` | Intel HD Audio: plays a short tone at boot; programs cannot play sound yet (x86-64 only) | QEMU: `intel-hda` |

None has been tested on real hardware. On a machine with disks, the installer writes to the one you choose.

## What the base ISO contains

Kernel, the virtio bus, network and randomness drivers, the Intel, Realtek, PCnet and vmxnet3 network cards, CDC-ECM and RNDIS USB network, USB (xHCI) and PS/2 keyboard and mouse, console (serial and screen), PCI/ACPI detection, network client and installer. No packages, HTTP server or desktop. No disk driver.

| Network in the ISO | Cards | Tested on |
| --- | --- | --- |
| `virtio-net` | virtual machines | QEMU |
| `intel-net` | e1000 and e1000e (including I217, I218 and I219), 82576, I210, I350, I225 and I226 | QEMU: `e1000`, `e1000e`, `igb` |
| `intel-net-virt` | the same Intel cards on ARM64 and RISC-V; has to be on the medium | QEMU: `e1000`, `igb` |
| `realtek-net` | 8139C+, 8168/8111, 8125 and 8126 | QEMU: `rtl8139` |
| `realtek-net-virt` | the same Realtek cards on ARM64 and RISC-V; has to be on the medium | QEMU: `rtl8139` |
| `pcnet` | AMD PCnet-PCI (VirtualBox and old virtual machines) | QEMU: `pcnet` |
| `vmxnet3` | VMware paravirtual | QEMU: `vmxnet3` |
| `vmxnet3-virt` | the same on ARM64 and RISC-V; has to be on the medium | QEMU: `vmxnet3` |
| `usb-input` | USB network: CDC-ECM adapters and RNDIS (Android phones sharing their connection), directly or behind a hub | QEMU: `usb-net`, in both modes |

The I219, I225/I226 and every Realtek gigabit and 2.5 gigabit card are **untested**: QEMU does not emulate them. With several cards, the first one that gets an address is used; without a cable, each one delays the boot by a few seconds.

## USB keyboard and mouse

`usb-input` drives the xHCI controller (USB 2 and 3) and keyboards and mice with the boot protocol. Tested in QEMU, not on real hardware.

It only sees what is plugged in at power-on, directly or behind hubs (up to five levels); there is no hot plugging. Only QEMU's hub (USB 1.1) has been tested: USB 2 and 3 hubs are untested. The keyboard layout (PS/2 and USB) is US; the Spanish one is chosen in the console with `loadkeys es` (remembered) or built in with `NANO_KEYBOARD=es`. The Spanish one types ñ, ç, ¿, ¡, ·, º, ª and composes accents and diaeresis with its dead keys; not €.

Other input drivers built into the ISO, x86-64 only and tested only in QEMU:

| Driver | Devices |
|---|---|
| `virtio-input` | keyboard, mouse and tablet of virtual machines |
| `usb-input` | also absolute pointers: USB tablets and remote consoles described by their HID report descriptor |
| VMware mouse | absolute pointer of VMware, VirtualBox and QEMU; only used while a program has the screen |

## Screen

The screen the firmware leaves is used as it is. `virtio-gpu`, built into the ISO, takes over in virtual machines that have that card, with the resolution the host asks for (1024x768 if it asks for none or for more than 16 MiB of image). It is the only way to get a picture where the firmware leaves no linear screen, as with `virtio-gpu-pci`. x86-64 only, tested only in QEMU; the resolution is not changed while running.

## Power and clock

Built into the kernel, x86-64 only:

- **Power button:** powers the machine off through ACPI. The installer does not watch it while it works.
- **Reboot:** uses the reset register the board declares, then the keyboard controller and port 0xCF9.
- **Clock:** the date and time of the board's clock are written to the console at boot (`NANO time=`), as they are stored: UTC or local time. The console shows it with `date`, taking it as UTC; applications cannot read it yet.

The watchdog is a repository driver (table above). Tested in QEMU, not on real hardware.

## Profiles and console

| Profile | What it installs | Opens |
|---|---|---|
| `core` | only the kernel and the drivers | the console |
| `server` | `httpd`, `secmon` | the console |
| `desktop` | `desktop` | the desktop |
| `ids` | `secids`, `secmon` | - |

Several can be chosen at once; `desktop` wins over the console. The console (`user@nanoos:~$ `) is part of the kernel, with [Linux-like commands](CONSOLE.md) (`help` lists them), over the serial port and, on x86-64, on screen with a PS/2, USB or virtio keyboard. It runs next to the services, and it appears when the desktop closes, fails or has no screen. A desktop that hangs without failing is only stopped by its CPU budget. Selections without any of these three profiles (single modules, `monitor`, `ai`) behave as before: the system ends when its programs do.

The desktop has a bar with a launcher for three windows: a terminal, notes (open at start) and information. Windows are dragged by their title, raised with a click and closed with their button; the one on top takes the keyboard. The terminal runs the console commands (`exit` closes the desktop). `Esc` closes the desktop and leaves the console.

Profiles can be changed later without reinstalling: boot the installer and answer `add desktop` or `remove server` instead of a list. The kernel on the disk is kept, so the medium must carry the same version (run `update` first otherwise); on x86-64 the change is tried on the next boot and rolled back if it fails. Removing every profile leaves `core`. On ARM64 and RISC-V the rewrite is not atomic.

On ARM64 and RISC-V the installer asks which profiles to install: `core` (the default), `server` and `desktop`; the profiles are recorded on the installed disk. `httpd`, `desktop` and `logger` run as user programs, taken from the installed disk if the medium carried them and otherwise downloaded from the signed repository on every boot. The console is on the serial port and, with `virtio-gpu`, on screen; it takes a `virtio` keyboard, and the desktop also a `virtio` mouse or tablet. USB keyboards on an xHCI controller are handled there too (tested in QEMU; mice never run); there is no PS/2 input, nor any other display, on those machines. `gaming` is not defined yet.

## Offline media

```powershell
cargo xtask iso server
```

The profile is `base` (no packages: they are downloaded), `core`, `server` or `desktop`. It writes `build/nanoos-server-offline.iso` for x86-64 and `build/nanoos-server-offline-arm64.img` and `-riscv64.img` (FAT disks, not ISOs) for the other two, all from the same manifests. With them the installation needs no network. The medium also serves `add` and `remove` on an installed disk. There is no offline medium for `ai` (its model is not packaged) or `gaming`.

## What it does not do yet

- **The repository is trusted by its key, not by certificates.** Downloads use TLS 1.3 against the P-256 key fixed at build time, so a public server such as GitHub cannot be used directly. See [HTTPS](#https).
- The DHCP lease is not renewed. Only the first DNS server and IPv4 addresses are used. Neither is authenticated.
- On ARM64 and RISC-V there is also a GPIO matrix keyboard (`gpio-matrix-keypad` in the device tree, over a PL061 GPIO, up to 8x8). Never run on any hardware; QEMU does not provide one.
- Keyboards: PS/2, USB (boot protocol and report descriptor, including NKRO and receivers of wireless keyboards), virtio and the serial port. HID over I2C keyboards and pointers (Intel LPSS controllers) are new and **not validated**: only tested against a simulated controller. Kionix accelerometers only log one reading at boot (the screen does not rotate by itself); the NAU8824 codec is only identified; the AXP288 battery chip is left alone, because its bus is shared with the processor. Also written but never run on any hardware: the Apple SPI keyboard of 2016-2017 MacBooks, and classic Bluetooth keyboards and mice over USB adapters on xHCI (pairing on every boot; no Bluetooth LE, and adapters that need vendor firmware will not work).
- Keyboards and mice on UHCI, OHCI and EHCI controllers are also handled (keyboard, mouse and hubs only, no storage, plugged in before power on). This code has not been tested yet.
- No sound for programs, and no sound on laptops whose audio needs a signed DSP firmware (Intel SST/SOF). Declared I2C and SPI devices are listed at boot (`NANO acpi.i2c=...`).
- No Wi-Fi. Of USB network only CDC-ECM and RNDIS: not the adapters that need a vendor driver, nor CDC-NCM. A phone must already be sharing its connection when the machine is powered on. Of hardware RAID only MegaRAID 1078 and 2108; disks behind Intel VMD and in an Intel RAID (each one separate) have only been tested simulated. SCSI controllers expose the first eight targets (LUN 0); storage must be in AHCI or NVMe mode in the BIOS. USB card readers are not SDHCI: they go through `usb-storage`.
- Drivers cannot be loaded from USB.
- Packages are not read from USB; "local packages" means included in the ISO itself.
- The `ai` macromodule needs the model on the medium: the base ISO cannot install it.
- No SSH: `server` is just the static HTTP server.
- Signing and TLS use public development keys unless `NANO_SIGNING_KEY` and `NANO_TLS_KEY` are set.
- Real hardware: only the live image on one x86-64 laptop, where it boots to the desktop and the USB keyboard works. Installation only on a Medion tablet (Cherry Trail, eMMC).

## Live image

`cargo xtask iso live` builds `nanoos-live.iso`, `nanoos-live-arm64.img` and
`nanoos-live-riscv64.img`. They run no installer and write to no disk on their
own. On x86-64 the image boots to the console; `cargo xtask iso live desktop`
makes it boot to the desktop. The ARM64 and RISC-V ones boot to the desktop,
which needs a virtio-gpu screen; without one you get the serial console.

On x86-64 the live session has a volume in memory, `/0`, with an eighth of the
free memory: files, scripts and users live there and are lost on power off. The
machine's disks follow as `/1`, `/2`…, and you can write to them yourself.

The x86-64 image also carries the `server` profile: `httpd` and `secmon` run
from boot (without a network `httpd` says so).

### Installing from the live session

As an administrator, type `setup-nano`. It ends the session and opens the
installer on the same medium, without a network: choose what to install
(`server`, or `core` for the console alone), the disk and the format, and
confirm with `YES` (`ERASE` if the disk has data). The disk holding the live
medium is pointed out and refused. The desktop is not on this medium.

To boot it from a USB stick, copy the contents of `build/usb-live` to one
formatted as FAT32. Or write `nanoos-live.iso` to the stick as it is, with
balenaEtcher, `dd` or Rufus in **DD image** mode (its ISO mode does not boot).
Either way the stick is wiped, and the installer refuses to install over it.
A stick prepared with Ventoy is **not** recognised as the live medium yet: do
not choose it as the target. Installing from the live session, from the CD
image and from a USB stick, has only been tested in QEMU.

## Data partition

If the disk has room (about 50 MiB or more in all), the installer formats what is left after the
system, and users, applications and files are kept there: it is `/0` in the console if no
other volume comes first. Updates and profile changes do not touch it. There is no maximum system size: each
system partition gets 1/64 of the disk, or twice what it takes if more, and the rest is for data. Small disks and already installed
ones stay as before: to get it, reinstall.

The installer asks for the format: **exFAT** (the default: Windows, Linux and macOS read and write it, and it has no practical size limit) **FAT32** (up to 2 TiB, files under 4 GiB), **NTFS** (created as version 1.2, which Windows upgrades when it mounts it; checked with the Linux NTFS tools, not yet with Windows) or **ext4** (up to 16 TiB, without journal or checksums). Disks under 100 MiB are not asked and get exFAT.

## Files

The [console](CONSOLE.md) has the commands, users and permissions. The system reads and writes FAT32, exFAT, ext2, ext3, ext4 and NTFS; volumes appear as `/0`, `/1`… under `/`.

- On FAT32, long names are limited to ASCII.
- Folders can be created and removed on every format. On ext, not inside a large indexed directory.
- On exFAT it does not write to a volume marked dirty. On NTFS it does not write to a dirty or hibernated volume, nor to compressed or encrypted files.
- On ext, it refuses to write to a volume that was not cleanly unmounted or that uses features it cannot keep consistent, and it cannot add files to large indexed directories; it does not use the journal, so a power cut during a write can leave errors for `e2fsck`.
- Volume 0 may be the boot partition of another system.
