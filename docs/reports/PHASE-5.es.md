# Informe de la fase 5 (2026-12-25)

[English](PHASE-5.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entorno

El mismo que en la [fase 1](PHASE-1.es.md): Windows 11, Rust 1.100.1, QEMU 11.1.0 (TCG, `q35`, 256 MiB, sin red).

## Entregado

- Procesos en anillo 3, cada uno con su espacio de direcciones; el kernel es inaccesible desde ellos.
- Planificador por turnos con expulsión por temporizador.
- Seis llamadas al sistema versionadas (`crates/nano-abi`): versión, salir, escribir, ceder, enviar y recibir. Los punteros del usuario se comprueban página a página.
- Mensajes de hasta 64 bytes entre procesos, con buzón de 4.
- Programas de usuario en Rust (`crates/nano-user`), como PE de base fija.
- Initrd propio, leído por UEFI de `EFI\NANO\INITRD`.

## Aceptación y regresión — `cargo xtask test`

39 pruebas unitarias del kernel y 4 de la imagen, superadas. Las imágenes de la [fase 2](PHASE-2.es.md) y las máquinas de la [fase 4](PHASE-4.es.md) siguen superadas.

| Initrd | Comprueba | Resultado |
|---|---|---|
| normal (`echo`, `reader`, `client`) | dos procesos intercambian mensajes mientras un tercero falla; no se pierde memoria | superada |
| hostil (además `porter`, `spinner`, `prober`) | leer el kernel, usar un puerto de E/S, no ceder la CPU y pasar punteros inválidos no afectan al resto | superada |
| dañado | se rechaza y el sistema arranca | superada |
| ausente | el sistema arranca | superada |

Clippy con `-D warnings` en todos los crates.

## Medidas — `cargo xtask measure` (5 arranques, `q35` de serie)

| Métrica | Fase 4 | Fase 5 |
|---|---|---|
| Ejecutable EFI (bytes) | 72 192 | 81 408 |
| Initrd (bytes, tres programas) | — | 7 764 |
| ISO (bytes) | 122 880 | 141 312 |
| Imagen del kernel en RAM (KiB) | 216 | 260 |
| Libre al terminar el arranque (KiB) | 254 576 | 254 524 |
| `efi_main` a `READY`, mediana (ms) | 37,5 | 53,9 (50,1–59,4) |
| QEMU a `READY`, mediana (ms) | 3 276 | 3 604 (3 238–3 660) |

El tiempo de arranque incluye ahora la ejecución de los tres programas de prueba.

Reproducibilidad: dos construcciones separadas por `cargo clean` dieron la misma ISO (SHA-256).

## Limitaciones

- No probado en hardware real.
- Los procesos solo se ejecutan durante el arranque; cuando ninguno puede avanzar, el sistema sigue y se detiene. No hay creación de procesos en marcha.
- Cada proceso dispone de 1 s de CPU: vale para la demostración, no para servicios.
- Cualquier proceso puede enviar a cualquiera, identificado por su número. No hay permisos ni nombres de servicio.
- La memoria de un proceso muerto se libera cuando terminan todos.
- Una CPU; el kernel no es expulsable. Sin SMEP, SMAP ni ASLR.
- Los controladores siguen en el kernel.

## Decisión pendiente

La hoja de ruta dejaba para ahora decidir los módulos cargables. Propuesta: no cargar código en el kernel; cuando haga falta descargar o actualizar un controlador, ejecutarlo como proceso. Requiere dar a los procesos acceso controlado a MMIO, DMA e interrupciones, que hoy no existe.
