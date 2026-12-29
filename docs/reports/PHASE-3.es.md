# Informe de la fase 3 (2026-12-25)

[English](PHASE-3.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entorno

El mismo que en la [fase 1](PHASE-1.es.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, sin red).

## Entregado

- Lectura de ACPI (RSDP, XSDT/RSDT) con validación de sumas y de rangos; de la MADT se sacan CPUs e IOAPIC, y de la MCFG la ventana ECAM.
- Enumeración PCI por los puertos 0xCF8/0xCFC, siguiendo puentes.
- Un ACPI ausente o defectuoso se informa y no impide arrancar.

## Aceptación y regresión — `cargo xtask test`

23 pruebas unitarias del kernel (4 nuevas de ACPI, 2 de PCI) y 3 de la imagen, superadas. Las 9 imágenes de la [fase 2](PHASE-2.es.md) siguen superadas.

Inventario, con comparación exacta de la lista PCI:

| Máquina | CPUs | Dispositivos PCI | Resultado |
|---|---|---|---|
| `q35` de serie | 1 | 5 | superada |
| `-smp 4`, un virtio-rng en el bus 0 y otro tras un puerto PCIe | 4 | 8 (uno en el bus 1) | superada |

Clippy con `-D warnings` en los crates del host y en el arranque.

## Medidas — `cargo xtask measure` (5 arranques)

| Métrica | Fase 2 | Fase 3 |
|---|---|---|
| Ejecutable EFI (bytes) | 32 768 | 43 520 |
| ISO (bytes) | 83 968 | 94 208 |
| Imagen del kernel en RAM (KiB) | 176 | 188 |
| Libre al terminar el arranque (KiB) | 254 616 | 254 604 |
| `efi_main` a `READY`, mediana (ms) | 30,1 | 34,3 (34,2–37,2) |
| QEMU a `READY`, mediana (ms) | 3 123 | 3 364 (3 220–3 530) |

El inventario imprime unas 25 líneas más por la serie; no se ha separado cuánto del tiempo añadido es eso y cuánto la exploración.

Reproducibilidad: dos construcciones separadas por `cargo clean` dieron la misma ISO (SHA-256).

## Limitaciones

- No probado en hardware real.
- Solo se leen las tablas ACPI situadas en memoria reservada por debajo de 4 GiB.
- PCI: solo identidad y clase. No se leen BAR, capacidades ni interrupciones.
- Solo se ve el árbol que cuelga del bus 0; un segundo puente raíz quedaría fuera.
- La ECAM se informa pero no se usa, así que no hay acceso a la configuración PCIe extendida.
- No se detectan dispositivos que no sean PCI (USB, puerto serie, teclado PS/2).
- Todavía no hay controladores: ningún dispositivo se usa a través de este inventario.
