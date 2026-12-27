# Aplicaciones

[English](APPS.md)

Una aplicación es un programa aparte: se compila en Windows con Cargo, se copia
a un disco y se ejecuta desde la terminal de Nano OS. Cambiarla por otra versión
no obliga a recompilar el kernel ni a regenerar la ISO.

## Herramientas en Windows

```powershell
rustup target add x86_64-unknown-none aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```

Para probar hace falta QEMU, y la imagen live una sola vez (`cargo xtask iso live`).

## Compilar, copiar, ejecutar y sustituir `hello`

```powershell
cargo build --release -p hello --target x86_64-unknown-none
cargo xtask app put target\x86_64-unknown-none\release\hello
cargo xtask app run x86_64
```

En la terminal de Nano OS (ventana del escritorio, o la consola tras `Esc`):

```
hello
hello 3
```

La primera termina con el código 0 y la segunda con el 3.

Para sustituirla, cambia `sdk/examples/hello/src/main.rs` y repite `build` y
`app put`. La siguiente vez que escribas `hello` se ejecuta la versión nueva.

Para ARM64 o RISC-V usa su target y `app run arm64` o `app run riscv64`. El disco
(`build\apps.img`) sirve para una arquitectura cada vez.

En un equipo real, copia el ejecutable a una carpeta `bin` de una memoria USB
FAT32 o exFAT con el Explorador de Windows. Para instalarlas, actualizarlas y quitarlas como paquetes, mira [paquetes](PACKAGES.es.md).

## Dónde se busca

`nombre` se busca en `/0/bin`, `/1/bin`… (la carpeta `bin` de cada volumen).
Una ruta con `/` ejecuta ese archivo.

## Crear una aplicación

Copia `sdk/examples/hello`, cambia el nombre y añádela al workspace. Necesita:

- `nano-sdk` como única dependencia.
- El `build.rs` del ejemplo, que enlaza con el guion del SDK.
- `#![no_std]`, `#![no_main]` y `nano_sdk::entry!(main)` con `fn main() -> u64`.

El SDK ofrece `print!`, `println!`, `args`, `exit` y `yield_now`.

## Formato del ejecutable

ELF64 estático (`ET_EXEC`), con este subconjunto:

- Enlazado en la base de usuario: `0x4000_0000_0000` en x86-64 y
  `0x20_0000_0000` en ARM64 y RISC-V.
- Segmentos `PT_LOAD` alineados a 4 KiB, ninguno escribible y ejecutable a la
  vez, sin reubicaciones ni bibliotecas.
- Una nota `PT_NOTE` de nombre `NanoOS`, tipo 1, con la versión de la ABI.
- El archivo y la imagen ocupan lo que permita la memoria, hasta 256 MiB de espacio de direcciones; 32 KiB de pila.

## ABI

El contrato está en `nano-abi`: números de llamada y registros, sin tipos de Rust.

| | número | argumentos |
| --- | --- | --- |
| x86-64 (`int 0x30`) | `rax` | `rdi`, `rsi` |
| ARM64 (`svc #0`) | `x8` | `x0`, `x1` |
| RISC-V (`ecall`) | `a7` | `a0`, `a1` |

Una aplicación solo puede llamar a `VERSION`, `EXIT`, `YIELD`, `WRITE` y `ARGS`.
El resto devuelve `DENIED`. Los errores son los valores más altos de `u64`.

Cada ejecutable anota `APP_ABI` (hoy 1). El sistema acepta de `APP_ABI_MIN` a
`APP_ABI`: añadir llamadas sube la segunda; un cambio incompatible, también la
primera. Una versión fuera del rango se rechaza antes de cargar.

## Aislamiento: qué hay y qué falta

Cada aplicación corre en modo usuario con su propio espacio de direcciones: un
fallo o un bucle sin fin la terminan a ella, no al sistema.

Falta: firma de las aplicaciones (se ejecuta cualquiera que esté en el disco),
usuarios y permisos, límites de disco y ASLR.

## Limitaciones

- Una aplicación a la vez y en primer plano; no hay `Ctrl+C`.
- Se la mata si gasta cerca de un segundo de CPU seguido.
- En la ventana del escritorio la salida aparece al terminar y se corta a 1 KiB.
- Sin entrada de teclado, archivos, `alloc`, procesos ni IPC.

## Siguientes fases

1. Entrada de usuario y archivos.
2. Memoria (`alloc`), procesos e IPC.
3. Paquete `.nano`: ejecutable, recursos y manifiesto (identificador, versión,
   arquitectura, ABI y módulos que necesita), firmado como los paquetes actuales,
   con instalar y desinstalar.
4. Ventanas, gráficos, audio y red. CLI `nano new | build | package | run`.
