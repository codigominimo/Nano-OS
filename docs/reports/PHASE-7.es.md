
# Fase 7 — red y primer macromódulo (Server)

[English](PHASE-7.md) · **Castellano**

> Informe de cuando se cerró la fase. El estado actual está en la [hoja de ruta](../ROADMAP.es.md) y en [hardware](../HARDWARE.es.md).

## Entregado

- Controlador `virtio-net` como módulo (solo si hay tarjeta); el transporte virtio admite varias colas.
- ARP, IPv4 y un TCP pasivo mínimo en `nano-kernel` (`net`), sin `unsafe` ni dependencias, probado en el host.
- Llamadas `NET_RECEIVE` y `NET_REPLY` (ABI versión 2). Sin trabajo, la CPU se detiene con `hlt`.
- HTTP fuera del kernel: el programa `httpd` sirve contenido estático.
- Macromódulos declarativos (`profile`): `server` = `logger` + `httpd`; `monitor` = `logger` + `beacon`.
- El instalador copia solo los paquetes elegidos. Un medio de mantenimiento retira un macromódulo y conserva lo compartido.

## Uso

```powershell
cargo xtask serve
```

Sirve en <http://127.0.0.1:8080/> sin instalar. `cargo xtask installer server monitor` genera la ISO instaladora.

## Pruebas ejecutadas (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test` pasa entero: 53 pruebas unitarias del kernel, 3 de `xtask`, las de fases anteriores y:

| Prueba | Comprueba |
|---|---|
| `net::installs-two-macromodules` | El paquete compartido se instala una vez |
| `net::serves-http-from-disk` | Peticiones desde el host: 200, 404 y 3000 bytes en varios segmentos |
| `net::removal-keeps-the-shared-package` | Quitar `monitor` conserva `logger` y `server` sigue sirviendo |
| `net::without-network-card` | El servidor termina y el arranque acaba |
| `net::removing-the-last-leaves-the-base` | El disco arranca sin programas |
| `net::removal-ignores-other-disks` | No escribe en un disco ajeno |

Además, `cargo xtask serve` respondió 200 a una petición del host. `cargo clippy -- -D warnings` (host y UEFI): sin avisos.

## Medidas

| Medida | Fase 6 | Fase 7 |
|---|---|---|
| EFI (bytes) | 129 024 | 143 360 |
| ISO (bytes) | 188 416 | 202 752 |
| Imagen del kernel en RAM (KiB) | 304 | 316 |
| RAM libre al terminar, sin tarjeta (KiB) | 254 480 | 254 468 |
| `boot.kernel_us`, mediana (mín–máx) | 54 941 (53 264–55 439) | 60 429 (53 026–65 053) |

El módulo `virtio-net` ocupa 57 632 bytes (declara 64 KiB). Los márgenes de arranque se solapan: con cinco muestras no se puede atribuir la diferencia. ISO idéntica tras `cargo clean` (SHA-256 `076F386E…E2FCC5`). No se ha medido latencia ni rendimiento de red.

## Límites

- Una conexión cada vez, solo puerto 80 y un único proceso puede usar la red.
- Petición de 1 KiB y respuesta de 4 KiB como mucho. El contenido va dentro del programa: no hay sistema de archivos.
- TCP sin control de congestión, sin respetar la ventana del otro extremo y con segmentos de 536 bytes. Ante una red hostil no está auditado ni sometido a fuzzing.
- IP fija `10.0.2.15` (red de usuario de QEMU): sin DHCP, DNS, ICMP ni TLS.
- La tarjeta se sondea en cada tick de 10 ms; no usa interrupciones.
- Con un servidor en marcha el arranque no llega a `NANO READY`.
- La retirada **no es atómica**: un corte durante la escritura puede dejar el disco sin arrancar. No se puede añadir un macromódulo a un disco ya instalado.
- Los macromódulos están definidos en el kernel, no en los paquetes; los servicios se localizan por número de proceso (`logger` es el 1).
- Quien arranque el medio de mantenimiento modifica el disco sin confirmación.
- No probado en hardware real.
