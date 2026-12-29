# Fase 6 — disco, instalador y paquetes firmados

[English](PHASE-6.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entregado

- Controlador `virtio-blk` como módulo (solo se activa si hay disco).
- Transporte virtio con peticiones de varios descriptores y lectura de la configuración del dispositivo.
- FAT12 (`fat`), GPT e instalación (`install`) y paquetes firmados (`package`) en `nano-kernel`, sin `unsafe` y probados en el host.
- El instalador copia el kernel y los paquetes a una partición EFI, relee cada escritura y escribe las tablas al final.
- `cargo xtask installer` genera `build/nano-install.iso`.

## Pruebas ejecutadas (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test`: código de salida 0. 46 pruebas unitarias del kernel y 3 de `xtask`; las imágenes de fases anteriores; y estas nuevas:

| Prueba | Comprueba |
|---|---|
| `install::to-empty-disk` | Instala en un disco a cero de 16 MiB |
| `install::boots-from-disk` | Arranca sin la ISO y ejecuta los programas instalados |
| `install::keeps-a-used-disk` | Un disco con datos queda idéntico byte a byte |
| `install::rejects-altered-package` | Un lote alterado no escribe nada en el disco |
| `install::without-disk` | Sin disco, informa y sigue |
| `install::runs-only-signed-programs` | El paquete alterado no se ejecuta; los íntegros sí |

`cargo clippy -- -D warnings` (host y UEFI): sin avisos.

## Medidas

| Medida | Fase 5 | Fase 6 |
|---|---|---|
| EFI (bytes) | 81 408 | 129 024 |
| ISO (bytes) | 141 312 | 188 416 |
| Imagen del kernel en RAM (KiB) | 260 | 304 |
| RAM libre al terminar (KiB) | 254 524 | 254 480 |
| `boot.kernel_us` (mediana) | 53 942 | 54 941 |

El aumento del EFI (+47 616 bytes) es de toda la fase; no se ha separado cuánto corresponde a la criptografía. ISO idéntica tras `cargo clean` (SHA-256 `D35F0BFD…F0E33C`), con la misma clave.

## Dependencia externa

`ed25519-dalek` 3.0.0 (BSD-3-Clause), sin características opcionales, con `curve25519-dalek` 5.1.0 en su versión escalar. Arrastra unas veinte dependencias de compilación y ejecución; las versiones quedan fijadas en `Cargo.lock`. No escribir a mano la criptografía justifica la excepción.

**Auditoría:** la conocida es la de Quarkslab (2019), sobre versiones antiguas y con `ed25519-dalek` revisado solo de forma marginal. No consta una auditoría de la versión 3.0.0.

## Límites

- La clave por defecto es de desarrollo y su semilla está en el código: cualquiera puede firmar con ella. Para otra, `NANO_SIGNING_KEY` (32 bytes).
- Sin Secure Boot: el kernel y el initrd no van firmados. La firma protege los paquetes, no a quien pueda sustituir el kernel.
- El instalador no pide confirmación: usa el primer disco virtio que considere vacío.
- «Vacío» significa primer y último MiB a cero; datos solo en el interior del disco no se detectan.
- Si se corta la instalación a medias, el disco queda sin tabla de particiones; no hay reanudación.
- **Sin hacer:** actualización y vuelta atrás, dependencias y versiones entre paquetes, macromódulos, repositorios en línea y registro en disco del hardware no soportado.
- Los paquetes son programas de usuario, no módulos del kernel.
- Solo virtio-blk y QEMU; no arranca instalando en discos SATA o NVMe. No probado en hardware real.
