# Informe de la fase 4 (2026-12-25)

[English](PHASE-4.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entorno

El mismo que en la [fase 1](PHASE-1.es.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, sin red).

## Entregado

- Manifiestos (identidad, versión, arquitecturas, tipo, dependencias, capacidades versionadas, conflictos, hardware, RAM máxima, activación).
- Resolutor: dependencias primero, versión compatible más alta, componentes compartidos una sola vez; rechaza ciclos, conflictos, ambigüedad, ausencias y arquitectura incorrecta.
- Gestor: carga solo lo que el hardware pide; un fallo afecta a ese módulo y a sus dependientes, no al arranque. Lista los dispositivos sin controlador.
- Dos módulos: `virtio-pci` (transporte compartido) y `virtio-rng` (entropía, por sondeo).
- Mapeo de MMIO sin caché ni ejecución.
- `__chkstk`: ya enlazan las funciones con más de 4 KiB de variables locales (limitación de las fases 2 y 3), sondeando la pila página a página.

## Aceptación y regresión — `cargo xtask test`

31 pruebas unitarias del kernel (6 nuevas de módulos, 2 de virtio) y 3 de la imagen, superadas. Las 9 imágenes de la [fase 2](PHASE-2.es.md) siguen superadas.

| Máquina | Comprueba | Resultado |
|---|---|---|
| `q35` de serie | ningún módulo se carga | superada |
| dos virtio-rng (uno tras un puente PCIe) | se cargan transporte y controlador; el controlador obtiene entropía de ambos | superada |
| virtio-rng solo con interfaz antigua | el controlador falla, el dispositivo queda sin reclamar y el sistema arranca | superada |

Conflictos y ciclos se prueban en el host: no hay módulos reales que los provoquen. Las tres máquinas comprueban además el inventario PCI de la fase 3 y que ningún módulo supere su RAM declarada.

## Medidas — `cargo xtask measure` (5 arranques, `q35` de serie)

| Métrica | Fase 3 | Fase 4 |
|---|---|---|
| Ejecutable EFI (bytes) | 43 520 | 72 192 |
| ISO (bytes) | 94 208 | 122 880 |
| Imagen del kernel en RAM (KiB) | 188 | 216 |
| Libre al terminar el arranque (KiB) | 254 604 | 254 576 |
| `efi_main` a `READY`, mediana (ms) | 34,3 | 37,5 (35,9–38,7) |
| QEMU a `READY`, mediana (ms) | 3 364 | 3 276 (3 149–3 817) |

### Coste incremental por módulo

Con dos virtio-rng presentes:

| Módulo | RAM al activarse | Declarada |
|---|---|---|
| `virtio-pci` | 0 bytes | 0 KiB |
| `virtio-rng` | 24 800 bytes | 32 KiB |

Un solo arranque de esa máquina (con una versión previa que solo cambiaba la RAM declarada) tardó 52,9 ms de `efi_main` a `READY`. La medida de RAM no incluye código: los módulos van enlazados en la imagen y la ocupan aunque no se carguen. No se ha separado cuánto de los 28 672 bytes añadidos al EFI corresponde a cada pieza.

La primera declaración de `virtio-rng` (16 KiB) era falsa: no contaba las tablas de páginas de su MMIO. La prueba de presupuesto se añadió para detectarlo.

Reproducibilidad: dos construcciones separadas por `cargo clean` dieron la misma ISO (SHA-256).

## Limitaciones

- No probado en hardware real.
- Sin carga de código en tiempo de ejecución ni descarga en caliente; se decidirá tras la fase 5.
- Los manifiestos son constantes en Rust; el formato serializado y la firma llegan con los paquetes (fase 6).
- El controlador solo comprueba que obtiene datos al arrancar: ningún otro componente los consume todavía.
- Solo virtio 1.0; sin interrupciones ni IOMMU.
- Un módulo que falla a medias no libera lo que ya había reservado.
