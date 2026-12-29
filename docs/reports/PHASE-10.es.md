# Fase 10 — ARM64 y RISC-V

[English](PHASE-10.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entregado

- `nano-virt`: arranque en las máquinas `virt` de QEMU para AArch64 (EL1) y RISC-V (modo S sobre OpenSBI), cargado con `-kernel`.
- En ambas: consola serie, excepciones, mapa de memoria del árbol de dispositivos, asignador de marcos, heap, paginación en identidad y temporizador.
- Paginación: código de solo lectura, datos no ejecutables, página nula y guarda de pila sin mapear.
- En `nano-kernel`, portables y probados en el host: `fdt` y `paging39` (tres niveles, Sv39 y AArch64).
- El asignador, el heap y la contabilidad de memoria son los mismos que en x86-64.

## Uso

```powershell
rustup target add aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```
```powershell
cargo xtask virt arm64
```
```powershell
cargo xtask virt riscv64
```

## Pruebas ejecutadas (QEMU 11.1.0, 256 MiB, TCG)

`cargo xtask test`: código de salida 0, con las pruebas anteriores de x86-64 y estas en `arm64` (cortex-a57) y `riscv64`:

| Caso | Resultado esperado |
|---|---|
| `boot` | Batería completa y `NANO READY` |
| `selftest-panic` | Pánico informado |
| `selftest-null` | Lectura de la dirección 0 rechazada |
| `selftest-write-code` | Escritura en código rechazada |
| `selftest-exec-data` | Ejecución de datos rechazada |
| `selftest-overflow` | Desbordamiento de pila informado |

## Medidas

| Medida | ARM64 | RISC-V |
|---|---|---|
| ELF (bytes) | 92 368 | 26 992 |
| Imagen en RAM, con pilas (KiB) | 112 | 108 |
| Tablas de páginas (KiB) | 24 | 28 |
| RAM libre al terminar (KiB) | 260 688 | 261 284 |

El tiempo de arranque no se ha medido. El ELF de ARM64 salió idéntico al reconstruirlo; el de RISC-V no se ha comprobado.

## Controladores (añadidos después)

| Controlador | ARM64 | RISC-V | Probado en |
|---|---|---|---|
| Bus PCIe (ECAM del árbol de dispositivos, bus 0, reparto de BAR) | sí | sí | QEMU |
| Disco `virtio-blk` (paquete firmado del repositorio) | sí | sí | QEMU: lectura y escritura |
| Discos `ahci` (SATA), `nvme` y `sdhci` (SD y eMMC), del repositorio | sí | sí | QEMU: lectura y escritura |
| Discos SCSI `virtio-scsi`, `pvscsi`, `megaraid` y `mptsas`, del repositorio | sí | sí | QEMU: lectura y escritura |
| Aleatoriedad `virtio-rng` | sí | sí | QEMU |
| Red `virtio-net` (mismo código que x86-64) | sí | sí | QEMU: dirección por DHCP |

La red y la aleatoriedad van enlazadas en el kernel. Los de disco se descargan: el kernel recibe la dirección en el argumento de arranque `nano.repo=a.b.c.d:puerto`, comprueba la firma del catálogo y del paquete (por ejemplo `nvme.aarch64.npk` o `.riscv64.npk`, un ELF reubicable) y lo carga con permisos por segmento. Sin repositorio no hay disco. No se instala nada en él ni se guarda lo descargado, y el kernel solo lee el disco al arrancar (la escritura es de la prueba).

## Límites

- Sin procesos, llamadas al sistema, programas del repositorio, servidor, teclado, pantalla, escritorio ni IA: siguen siendo solo de x86-64. Sin puentes PCI ni USB.
- Arrancan por UEFI desde un disco FAT (`nano-efi` lleva el kernel dentro y toma del firmware el árbol de dispositivos y el mapa de memoria), probado solo con el EDK II de QEMU con `acpi=off`. En ARM64 acepta que el firmware entregue el control en EL1 o en EL2 (en ese caso baja a EL1; el kernel no usa EL2). Sin ACPI, sin ISO y sin probar en placas reales.
- Instalación: si el volumen de arranque lleva `EFI/NANO/INSTALL`, el kernel pregunta por el puerto serie en qué disco vacío (de 3 MiB o más) escribir una GPT con la partición de arranque, y pide confirmación. La dirección del repositorio va en `EFI/NANO/REPO` y se conserva; sin repositorio no hay controlador de disco y no se instala. Probado en QEMU con `virtio-blk`. No hay actualización ni eliminación de módulos en lo instalado.
- Las direcciones de la UART, el GIC y el dispositivo de salida son las de `virt`, no se leen del árbol.
- Una sola CPU. No hay ARM de 32 bits ni ESP32.
