# Nano OS

Sistema operativo propio, minimalista y modular, escrito en Rust. No es una distribución Linux.

**Estado: fase 10 completada**. ARM64 y RISC-V solo tienen la [batería básica](docs/reports/PHASE-10.md); el resto es de x86-64 (escritorio mínimo: `cargo xtask desktop`; generación de texto con un modelo diminuto: `cargo xtask ai`) — ISO UEFI x86-64 que arranca en QEMU con memoria, temporizador y procesos aislados propios, carga solo los módulos que el hardware necesita (virtio-rng, virtio-blk, virtio-net), se instala en un disco vacío, rechaza paquetes alterados y sirve HTTP estático con el macromódulo Server. Sin actualizaciones y sin probar en hardware real.

Licencia [MIT](LICENSE).

## Requisitos

- Rust estable (probado con 1.100.1) con el destino `x86_64-pc-windows-msvc`. Incluye `rust-lld`; no hace falta Visual Studio para la imagen.
- QEMU con firmware UEFI `edk2-x86_64-code.fd` (probado con 11.1.0).
- Una dependencia de Cargo (`ed25519-dalek`, para las firmas); sin herramientas de ISO.

En un host que no sea Windows: `rustup target add x86_64-pc-windows-msvc` (no probado).

## Uso

La ISO abre un instalador que descarga los módulos elegidos: ver [instalación modular](docs/INSTALL.md).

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

`serve` arranca el servidor HTTP en <http://127.0.0.1:8080/>. `desktop` abre el escritorio en una ventana de QEMU.

`installer` deja `build/nano-install.iso`, que **instala sin preguntar** en el primer disco virtio vacío. Los paquetes se firman con una clave de desarrollo pública salvo que `NANO_SIGNING_KEY` apunte a una propia.

`build` deja la ISO del instalador en `build/nano-setup.iso`; `run` la abre con red y repositorio, `boot` arranca el disco instalado y `demo` arranca el sistema de ejemplo sin instalar. Si QEMU o el firmware no se detectan, define `NANO_QEMU` y `NANO_OVMF`.

## ARM64 y RISC-V

`cargo xtask test` también los prueba, así que necesita:

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```
```powershell
cargo xtask virt arm64
```

## IA

El modelo no se incluye. Descarga [`stories260K.gguf`](https://huggingface.co/ggml-org/models/tree/main/tinyllamas) (1,1 MiB) en `models/` y ejecuta:

```powershell
cargo xtask ai
```

Continúa un cuento en inglés dentro de QEMU. Detalles y límites en el [informe de la fase 9](docs/reports/PHASE-9.md).

## Estructura

| Ruta | Contenido |
|---|---|
| `crates/nano-kernel` | Núcleo (`no_std`, sin `unsafe`), probado en el host |
| `crates/nano-abi` | Contrato entre el kernel y los programas |
| `crates/nano-gui` | Ventanas y letra del escritorio |
| `crates/nano-ai` | Lector GGUF e inferencia |
| `crates/nano-virt` | Arranque en ARM64 y RISC-V |
| `crates/nano-user` | Programas de usuario |
| `crates/modules`, `crates/macro-modules` | Manifiestos de módulos y macromódulos |
| `crates/nano-boot` | Arranque UEFI y código x86-64 |
| `xtask` | Construcción de la ISO, QEMU, pruebas y medidas |
| `docs/` | [Arquitectura](docs/ARCHITECTURE.md), [hoja de ruta](docs/ROADMAP.md) e [informes](docs/reports/) |
