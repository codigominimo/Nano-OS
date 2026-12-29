# Informe de la fase 2 (2026-12-25)

[English](PHASE-2.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entorno

El mismo que en la [fase 1](PHASE-1.es.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, sin red).

## Entregado

- Asignador de marcos con liberación (un bit por marco) que rechaza dobles liberaciones.
- Tablas de páginas propias en identidad: página nula y páginas de guarda sin mapear; código de solo lectura; datos sin ejecución.
- Recuperación de la memoria de arranque del firmware.
- Heap de 256 KiB (`alloc`).
- TSS y pila aparte para el doble fallo.
- Temporizador a 100 Hz (PIT y PIC 8259).

## Aceptación y regresión — `cargo xtask test`

17 pruebas unitarias del kernel y 3 de la imagen, superadas. Imágenes en QEMU:

| Prueba | Comprueba | Resultado |
|---|---|---|
| `nano` | arranque completo, páginas, recuperación, marcos, heap, un tick, salida 33 | superada |
| `nano-selftest-panic` | un pánico se informa (salida 35) | superada |
| `nano-selftest-fault` | `ud2` llega como vector 6 | superada |
| `nano-selftest-null` | leer la dirección 0 falla (vector 14, error 0x0) | superada |
| `nano-selftest-write-code` | escribir sobre el código falla (error 0x3) | superada |
| `nano-selftest-exec-data` | ejecutar datos falla (error 0x11) | superada |
| `nano-selftest-overflow` | desbordar la pila se informa como doble fallo, sin reinicio | superada |
| `nano-selftest-memory` | llena y libera todos los marcos libres, incluidos los recuperados; el heap rechaza una reserva imposible | superada |
| `nano-selftest-timer` | 50 ticks coinciden con el TSC (±20 %) | superada |

Clippy con `-D warnings` en los crates del host y en el arranque.

## Medidas — `cargo xtask measure` (5 arranques)

| Métrica | Fase 1 | Fase 2 |
|---|---|---|
| Ejecutable EFI (bytes) | 25 088 | 32 768 |
| ISO (bytes) | 75 776 | 83 968 |
| Imagen del kernel en RAM (KiB) | 140 | 176 |
| Libre al terminar el arranque (KiB) | 215 320 ¹ | 254 616 |
| `efi_main` a `READY`, mediana (ms) | 14,8 | 30,1 (29,6–32,3) |
| QEMU a `READY`, mediana (ms) | 3 222 | 3 123 (2 890–3 222) |

¹ Libre según el mapa del firmware; la fase 1 no reservaba nada más.

Coste en RAM de la fase 2: heap 256 KiB, tablas de páginas 60 KiB, mapa de marcos 8 KiB. Memoria recuperada del firmware: 40 296 KiB.

El arranque del kernel tarda unos 15 ms más. La causa principal prevista es la espera del primer par de ticks (10 a 20 ms); no se ha medido por separado.

Reproducibilidad: dos construcciones separadas por `cargo clean` dieron la misma ISO (SHA-256).

## Limitaciones

- No probado en hardware real ni con otro firmware.
- El temporizador usa PIT y PIC; el APIC queda para cuando haya inventario de hardware. Las interrupciones solo se activan mientras el kernel espera ticks.
- El heap es fijo (256 KiB) y no crece.
- Las tablas solo saben mapear: aún no se puede desmapear ni cambiar permisos.
- Los servicios de ejecución de UEFI no se pueden llamar: su código queda sin permiso de ejecución.
- Una función con más de 4 KiB de variables locales no enlaza (falta `__chkstk`).
- Una sola CPU.
