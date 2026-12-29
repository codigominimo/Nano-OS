# Nano OS

[English](README.md) · **Castellano**

Sistema operativo propio, minimalista y modular, escrito en Rust. No es una distribución Linux.

**Versión 0.2.1.** Probado en QEMU y, en hardware real, en un único portátil (x86-64, Intel Cherry Trail), donde la imagen en vivo arranca en el escritorio y el teclado USB funciona. ARM64 y RISC-V solo se han probado en QEMU. Los controladores UHCI, OHCI, EHCI, SPI y de teclado matricial por GPIO, y el Bluetooth, **no se han ejecutado nunca**. Los discos, las tarjetas de red y el USB xHCI usan interrupciones; en QEMU están probadas, en hardware real no. Con IOMMU, los controladores cargables solo alcanzan su propia memoria. En x86-64 se puede [actualizar el sistema, con vuelta atrás](docs/KERNEL-UPDATE.es.md).

| | x86-64 | ARM64 y RISC-V |
|---|---|---|
| Arranque UEFI | ISO o memoria USB | disco FAT, sin ACPI |
| Instalación en disco vacío | sí, con confirmación | sí, con confirmación por puerto serie |
| Controladores del repositorio firmado | disco | disco |
| Discos | virtio, SATA, NVMe, SD/eMMC, USB, IDE, SCSI/SAS/RAID | virtio, SATA, NVMe, SD/eMMC, SCSI/SAS/RAID |
| Red | virtio, Intel, Realtek, PCnet, vmxnet3, USB (CDC-ECM, RNDIS) | virtio, Intel, Realtek, vmxnet3 |
| Teclado, ratón y pantalla | PS/2, USB (con concentradores y tabletas), virtio, ratón de VMware, virtio-gpu | virtio, virtio-gpu |
| Procesos y servidor HTTP | sí | sí |
| Escritorio | sí | sí |
| [Consola](docs/CONSOLE.es.md) con órdenes como las de Linux | sí | sí |
| Usuarios y permisos de archivos | sí | sí |
| IA | sí | no |

El sistema está en inglés y con teclado estadounidense. `NANO_LANG=es` compila los instaladores y el escritorio en castellano (los diagnósticos siguen en inglés) y `NANO_KEYBOARD=es`, la distribución española (solo signos ASCII).

Licencia [MIT](LICENSE).

## Requisitos

- Rust estable (probado con 1.100.1) con el destino `x86_64-pc-windows-msvc`. Incluye `rust-lld`; no hace falta Visual Studio para la imagen.
- QEMU con su firmware UEFI `edk2-*` (probado con 11.1.0).
- Dependencias de Cargo solo para criptografía (`ed25519-dalek` para las firmas; `embedded-tls`, `p256` y `sha2` para HTTPS, más `rustls` en el servidor de desarrollo); sin herramientas de ISO.
- Para ARM64 y RISC-V, también para `cargo xtask test`, `run` y `repo`:

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```

En un host que no sea Windows: `rustup target add x86_64-pc-windows-msvc` (no probado).

## Uso

Para probarlo sin instalar, `cargo xtask iso live` genera [imágenes en vivo](docs/INSTALL.es.md#imagen-en-vivo) para las tres arquitecturas. `cargo xtask iso <base|core|server|desktop>` genera medios de instalación.

La ISO abre un instalador que descarga del repositorio los controladores y módulos que hacen falta: ver [instalación modular](docs/INSTALL.es.md), que explica también cómo probar en un PC real.

```powershell
cargo xtask build
```
```powershell
cargo xtask run
```
```powershell
cargo xtask test
```
```powershell
cargo xtask measure
```
```powershell
cargo xtask installer server monitor
```
```powershell
cargo xtask serve
```

- `build` deja la ISO del instalador en `build/nano-setup.iso` y su contenido en `build/usb`; `run` la abre con red y repositorio, `boot` arranca el disco instalado y `demo` arranca el sistema de ejemplo sin instalar.
- `repo` sirve el repositorio en este equipo; con `--lan`, en la red local.
- `serve` arranca el servidor HTTP en <http://127.0.0.1:8080/>. `desktop` abre el escritorio en una ventana de QEMU.
- `installer` deja `build/nano-install.iso`, que **instala sin preguntar** en el primer disco virtio vacío.

Los paquetes se firman con una clave de desarrollo pública salvo que `NANO_SIGNING_KEY` apunte a una propia. Si QEMU o el firmware x86-64 no se detectan, define `NANO_QEMU` y `NANO_OVMF`.

## Consola

La [consola](docs/CONSOLE.es.md) se comporta como una terminal de Linux: edición de línea, historial y Tab; órdenes de archivos y texto con tuberías y redirección; `lspci`, `lsusb`, `lsmod`, `rmmod`, `dmesg`; `ip`, `ping`, `nslookup`, `wget`; usuarios con contraseña opcional y permisos (`chmod`, `chown`). No hay scripts, comodines ni trabajos en segundo plano.

Para probarla en las tres arquitecturas a la vez:

```powershell
cargo xtask console
```

## ARM64 y RISC-V

Probados en las máquinas `virt` de QEMU. `virt` arranca el kernel directamente:

```powershell
cargo xtask virt arm64
```

Para instalar, genera el disco (la dirección es la del repositorio vista desde la máquina) y sirve el repositorio:

```powershell
cargo xtask virt arm64 media 10.0.2.2:8000
```
```powershell
cargo xtask repo
```

Con `riscv64` en lugar de `arm64`, lo mismo para RISC-V. Detalles y límites en el [informe de la fase 10](docs/reports/PHASE-10.es.md).

## IA

El modelo no se incluye. Descarga [`stories260K.gguf`](https://huggingface.co/ggml-org/models/tree/main/tinyllamas) (1,1 MiB) en `models/` y ejecuta:

```powershell
cargo xtask ai
```

Continúa un cuento en inglés dentro de QEMU. Detalles y límites en el [informe de la fase 9](docs/reports/PHASE-9.es.md).

## Estructura

| Ruta | Contenido |
|---|---|
| `crates/nano-kernel` | Núcleo (`no_std`, sin `unsafe`), probado en el host |
| `crates/nano-boot` | Arranque UEFI y código x86-64 |
| `crates/nano-virt` | Kernel de ARM64 y RISC-V |
| `crates/nano-efi` | Cargador UEFI de ARM64 y RISC-V |
| `crates/nano-loader` | Cargador de los discos instalados en x86-64 |
| `crates/nano-driver` | Contrato y código común de los controladores |
| `crates/nano-abi` | Contrato entre el kernel y los programas |
| `crates/nano-gui` | Ventanas y letra del escritorio |
| `crates/nano-ai` | Lector GGUF e inferencia |
| `crates/nano-user` | Programas de usuario |
| `crates/modules`, `crates/macro-modules` | Controladores, manifiestos de módulos y macromódulos |
| `xtask` | Construcción de imágenes, repositorio, QEMU, pruebas y medidas |
| `sdk/` | SDK de [aplicaciones](docs/APPS.es.md), ejemplos y [paquetes `.nano`](docs/PACKAGES.es.md) |
| `docs/` | [Arquitectura](docs/ARCHITECTURE.es.md), [consola](docs/CONSOLE.es.md), [aplicaciones](docs/APPS.es.md), [hoja de ruta](docs/ROADMAP.es.md), [hardware](docs/HARDWARE.es.md) e [informes](docs/reports/) |
