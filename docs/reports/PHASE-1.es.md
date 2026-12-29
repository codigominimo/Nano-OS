# Informe de la fase 1 (2026-12-25)

[English](PHASE-1.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entorno

Windows 11, AMD Ryzen 7 3750H, Rust 1.100.1, QEMU 11.1.0 (emulación TCG, máquina `q35`, 256 MiB, sin red).

## Aceptación y regresión — `cargo xtask test`

| Prueba | Comprueba | Resultado |
|---|---|---|
| 6 unitarias del kernel | contrato de arranque, estadísticas, asignador | superadas |
| 3 unitarias de la imagen | cadena FAT12, límite, catálogo El Torito, determinismo | superadas |
| QEMU `nano` | arranque, breakpoint, memoria, marcos, `READY`, salida 33 | superada |
| QEMU `nano-selftest-panic` | un pánico se informa y falla (salida 35) | superada |
| QEMU `nano-selftest-fault` | `ud2` llega al manejador como vector 6 (salida 35) | superada |

Clippy con `-D warnings` en los crates del host y del arranque.

## Medidas — `cargo xtask measure` (5 arranques)

| Métrica | Valor |
|---|---|
| Ejecutable EFI | 25 088 bytes |
| ISO | 75 776 bytes |
| Imagen del kernel en RAM (incluye pila de 64 KiB) | 140 KiB |
| RAM descrita por el firmware | 255 756 KiB |
| Libre de inmediato | 215 320 KiB |
| Recuperable del firmware (fase 2) | 40 296 KiB |
| De lanzar QEMU a `READY` | mediana 3 222 ms (3 071–3 820) |
| De `efi_main` a `READY` (TSC) | mediana 14,8 ms (14,1–15,7) |
| Coste incremental por módulo | no aplica: aún no hay módulos |

El tiempo total está dominado por QEMU y el firmware. El tiempo del kernel usa un TSC calibrado con `Stall` e incluye 10 ms de esa calibración y la salida serie. No son cifras de hardware real.

Reproducibilidad: dos construcciones separadas por `cargo clean`, en la misma máquina y ruta, dieron ISO idénticas (SHA-256).

## Limitaciones

- No probado en hardware real ni con otro firmware. Sin Secure Boot.
- La ISO no es híbrida: copiada tal cual a un USB puede no arrancar.
- Se usan las tablas de páginas del firmware; la memoria de arranque aún no se recupera.
- Sin pila separada para doble fallo: desbordar la pila reinicia la máquina.
- Interrupciones externas deshabilitadas; una sola CPU.
