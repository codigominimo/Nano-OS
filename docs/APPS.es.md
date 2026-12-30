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

En x86-64, fírmalo antes: `cargo xtask app sign target\x86_64-unknown-none\release\hello`.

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

Con `nano new`: la guía, el manifiesto y la API están en [SDK](SDK.es.md).

## Formato del ejecutable

ELF64 estático (`ET_EXEC`), con este subconjunto:

- Enlazado en la base de usuario: `0x4000_0000_0000` en x86-64 y
  `0x20_0000_0000` en ARM64 y RISC-V.
- Segmentos `PT_LOAD` alineados a 4 KiB, ninguno escribible y ejecutable a la
  vez, sin reubicaciones ni bibliotecas.
- Una nota `PT_NOTE` de nombre `NanoOS`, tipo 1, con la versión de la ABI.
- Los programas se cargan del disco página a página según se usan, así que no tienen que caber en memoria: las páginas de solo lectura (código y constantes) se descartan y se vuelven a leer cuando falta memoria; los datos escritos se quedan. La imagen ocupa hasta 32 GiB de espacio de direcciones; una aplicación puede pedir más memoria mientras se ejecuta (62 GiB de espacio de direcciones en ARM64 y RISC-V, 446 GiB en x86-64), tanta como tenga libre la máquina; la pila empieza en 32 KiB y crece según se usa, hasta 256 MiB, mientras quede libre 1/16 de la memoria.

## ABI

El contrato está en `nano-abi`: números de llamada y registros, sin tipos de Rust.

| | número | argumentos |
| --- | --- | --- |
| x86-64 (`int 0x30`) | `rax` | `rdi`, `rsi`, `rdx` |
| ARM64 (`svc #0`) | `x8` | `x0`, `x1`, `x2` |
| RISC-V (`ecall`) | `a7` | `a0`, `a1`, `a2` |

Una aplicación solo puede llamar a `VERSION`, `EXIT`, `YIELD`, `WRITE`, `ARGS` y,
desde la ABI 2, `READ_LINE`, `STAT` y `LIST`; desde la ABI 3, `READ_FILE`,
`WRITE_FILE`, `APPEND_FILE`, `REMOVE` y `MKDIR`; desde la ABI 4, `MEMORY`; desde la ABI 5, `CLOCK`, `SLEEP`, `DISPLAY_OPEN`, `INPUT_WAIT` e `INPUT_POLL`, las tres últimas con el permiso `display` y de momento solo en x86-64. `STAT`, `LIST` y `READ_FILE` piden `files.read`, y las otras
cuatro, `files.write`. El resto devuelve `DENIED`. Los errores son los valores más altos
de `u64`.

Cada ejecutable anota `APP_ABI` (hoy 5). El sistema acepta de `APP_ABI_MIN` a
`APP_ABI`: añadir llamadas sube la segunda; un cambio incompatible, también la
primera. Una versión fuera del rango se rechaza antes de cargar.

## Aislamiento: qué hay y qué falta

Cada aplicación corre en modo usuario con su propio espacio de direcciones: un
fallo o un bucle sin fin la terminan a ella, no al sistema.

Hay tres permisos, `files.read`, `files.write` y `display`, que se declaran en el manifiesto y se aceptan al instalar.
Además, ninguna aplicación escribe en `EFI`, `/N/etc` ni `/N/nano`, aunque su usuario pueda. En x86-64 solo se instalan y ejecutan aplicaciones [firmadas](SECURITY.es.md); en ARM64 y RISC-V, cualquiera. Falta: límites
de disco y ASLR. Las aplicaciones se ejecutan como el usuario que está dentro, así
que `STAT` y `LIST` respetan los [permisos de archivos](CONSOLE.es.md#permisos).

## Limitaciones

- Una aplicación a la vez y en primer plano; `Ctrl+C` la para en cualquier momento.
- La lanzada desde la consola no tiene límite de tiempo de CPU; a la que lanza un programa del sistema (la ventana del escritorio) se la mata tras cerca de un segundo de CPU seguido.
- En la ventana del escritorio la salida aparece al terminar y se corta a 1 KiB.
- La entrada por líneas solo llega desde la consola, no desde el escritorio.
- Sin procesos hijos ni IPC. Añadir escribe solo lo nuevo (salvo en archivos ext con huecos y en los muy pequeños de NTFS, que se rehacen).

## Siguientes fases

1. Procesos e IPC (la memoria dinámica ya está).
2. Firma de los paquetes `.nano` (hecha en x86-64).
3. Ventanas, audio y red (la pantalla entera, el teclado y el ratón ya están en x86-64).
