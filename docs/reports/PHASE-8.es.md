# Fase 8 — escritorio por software

[English](PHASE-8.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entregado

- Pantalla lineal que deja el firmware (GOP), mapeada solo en el proceso que la pide.
- Teclado y ratón PS/2 por sondeo; el controlador se inicializa al abrir la pantalla.
- Llamadas `DISPLAY_OPEN` e `INPUT_WAIT` (ABI versión 3).
- `nano-gui`: letra propia, una ventana que se arrastra y se cierra, cursor y repintado solo de lo que cambia, sin copia de la pantalla. Sin `unsafe` y probado en el host.
- Programa `desktop` fuera del kernel y macromódulo `desktop` (`logger` + `desktop`).

## Uso

```powershell
cargo xtask desktop
```

Abre una ventana de QEMU. Escribe, arrastra por la barra de título, cierra con la X; `Esc` sale.

## Pruebas ejecutadas (QEMU 11.1.0, q35, 256 MiB, TCG, 1280×800)

`cargo xtask test`: código de salida 0. 62 pruebas unitarias (56 de `nano-kernel`, 3 de `nano-gui`, 3 de `xtask`), las de fases anteriores y:

| Prueba | Comprueba |
|---|---|
| `gui::installs-the-desktop` | Instala el macromódulo en un disco vacío |
| `gui::window-keyboard-and-mouse` | Desde ese disco: escribir, borrar, mover el ratón, arrastrar, cerrar y salir |

En cada paso la captura de QEMU coincide punto por punto con el modelo. Queda una en `build/desktop.png`. `cargo clippy -- -D warnings` (host y UEFI): sin avisos.

`cargo xtask desktop` (la ventana interactiva) **no se ha ejecutado**: las pruebas usan QEMU sin ventana.

## Medidas

| Medida | Fase 7 | Fase 8 |
|---|---|---|
| EFI (bytes) | 143 360 | 146 944 |
| ISO (bytes) | 202 752 | 206 848 |
| Imagen del kernel en RAM (KiB) | 316 | 316 |
| RAM libre al terminar, sin escritorio (KiB) | 254 468 | 254 468 |
| `boot.kernel_us`, mediana (mín–máx) | 60 429 (53 026–65 053) | 51 692 (49 697–52 482) |

El programa `desktop` ocupa 11 264 bytes. La pantalla (4 000 KiB) es memoria del dispositivo. No se ha medido la latencia de la entrada ni el tiempo de repintado. ISO idéntica tras `cargo clean` (SHA-256 `4E1FCC3D…750467`).

## Límites

- Una sola ventana y un solo programa gráfico: no hay compositor ni API de ventanas para otros procesos.
- La resolución es la que deje el firmware.
- Solo PS/2 (sin USB ni virtio-input), distribución de teclado estadounidense, sin mayúsculas, rueda ni teclas extendidas.
- La letra solo tiene mayúsculas, cifras y `. , : -`; los demás signos salen en blanco.
- Se sondea en cada tick de 10 ms.
- Los controladores de pantalla y PS/2 están en `nano-boot`, no son módulos del gestor.
- El mapeo de la pantalla sin caché puede ser lento en hardware real, donde no se ha probado.
