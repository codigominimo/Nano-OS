<div align="center">

# Nano OS

**Un sistema operativo propio, pequeño y modular, escrito desde cero en Rust.**
No es una distribución Linux.

[English](README.md) · **Castellano**

Versión 0.2.1 · x86-64 · ARM64 · RISC-V · [Licencia MIT](LICENSE)

<img src="docs/images/desktop.png" alt="Escritorio de Nano OS en QEMU" width="720">

</div>

## Qué es

Nano OS arranca por UEFI, detecta el equipo y carga solo lo que ese equipo necesita. La imagen base cabe en alrededor de un mega; lo demás se descarga, firmado, de un repositorio.

- **Modular de verdad.** Los controladores son paquetes aparte, firmados. El instalador elige los que pide tu hardware.
- **Tres arquitecturas.** x86-64, ARM64 y RISC-V comparten el mismo núcleo.
- **Una consola que ya conoces.** Órdenes como las de Linux, con tuberías, usuarios y permisos.
- **Archivos de otros sistemas.** Lee y escribe FAT32, exFAT, ext2/3/4 y NTFS.
- **Seguro donde puede.** Núcleo lógico sin `unsafe`, procesos aislados, paquetes firmados, TLS 1.3 y aislamiento de DMA con IOMMU para los controladores cargables.
- **Escritorio, servidor e IA.** Ventanas, un servidor HTTP e inferencia de un modelo pequeño (IA solo en x86-64).
- **Actualizaciones con vuelta atrás** en x86-64.

## Pruébalo

Con Rust estable y QEMU instalados:

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```
```powershell
cargo xtask iso live
```
```powershell
cargo xtask run
```

La primera orden de `xtask` genera [imágenes en vivo](docs/INSTALL.es.md#imagen-en-vivo), que no escriben en ningún disco; la segunda abre el instalador en QEMU. También hay imágenes listas en las [publicaciones](https://github.com/codigominimo/Nano-OS/releases).

## En qué estado está

Es un proyecto en desarrollo, no un sistema para uso diario. Casi todo está probado **solo en QEMU**.

| Área | Estado |
|---|---|
| Arranque, memoria, procesos, instalación, red, escritorio | probado en QEMU |
| Discos (virtio, SATA, NVMe, SD/eMMC, USB, IDE, SCSI/SAS/RAID) | probado en QEMU |
| Interrupciones e IOMMU (VT-d, SMMUv3, RISC-V) | probado en QEMU |
| Imagen en vivo en hardware real | un portátil x86-64: escritorio y teclado USB |
| Instalación en hardware real | una tableta Medion con eMMC |
| Portátiles: I2C-HID, táctil, acelerómetros (etapa 6) | **escrito, no validado en ningún equipo** |
| UHCI, OHCI, EHCI, SPI, teclado matricial, Bluetooth | **nunca ejecutado** |
| Wi-Fi, sonido para programas, batería | no existe |

La instalación en disco se ha probado en un equipo real: una tableta Medion con eMMC.

El sistema está en inglés y con teclado estadounidense; `NANO_LANG=es` y `NANO_KEYBOARD=es` compilan el castellano y la distribución española.

## Documentación

| | |
|---|---|
| [Instalación](docs/INSTALL.es.md) | medios, perfiles, controladores, PC real y límites |
| [Consola](docs/CONSOLE.es.md) | órdenes, usuarios y permisos |
| [Arquitectura](docs/ARCHITECTURE.es.md) | cómo está hecho y por qué |
| [Hardware](docs/HARDWARE.es.md) | controladores, estado de cada uno y plan |
| [Aplicaciones](docs/APPS.es.md), [SDK](docs/SDK.es.md), [paquetes](docs/PACKAGES.es.md) | escribir programas para Nano OS |
| [Actualización](docs/KERNEL-UPDATE.es.md) | actualizar y volver atrás |
| [Hoja de ruta](docs/ROADMAP.es.md) e [informes](docs/reports/) | lo hecho y lo pendiente |

## Para desarrollar

| Orden | Qué hace |
|---|---|
| `cargo xtask build` | ISO del instalador en `build/nano-setup.iso` |
| `cargo xtask run` / `boot` | instalar en QEMU / arrancar lo instalado |
| `cargo xtask iso <live\|base\|core\|server\|desktop>` | imágenes en vivo o de instalación |
| `cargo xtask virt arm64` (o `riscv64`) | arrancar en las otras arquitecturas |
| `cargo xtask console` | probar la consola en las tres |
| `cargo xtask test` | batería completa |

Requiere Rust estable (probado con 1.100.1, host `x86_64-pc-windows-msvc`) y QEMU con firmware UEFI `edk2-*` (probado con 11.1.0). Los paquetes se firman con una clave pública de desarrollo salvo que definas `NANO_SIGNING_KEY`. Si QEMU no se detecta, define `NANO_QEMU` y `NANO_OVMF`.

El código está en `crates/` (núcleo en `nano-kernel`, arranque en `nano-boot` y `nano-virt`, controladores en `modules`), las herramientas en `xtask` y el SDK en `sdk/`.
