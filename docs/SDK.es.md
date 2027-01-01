# Nano SDK y la herramienta `nano`

[English](SDK.md)

Desarrollo de aplicaciones desde Windows: crear, compilar, empaquetar y probar,
sin tocar el kernel ni regenerar la ISO.

## Instalar el entorno en Windows

Hace falta Rust (con `rustup`), este repositorio clonado y, para probar, QEMU.

```powershell
rustup target add x86_64-unknown-none aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
cargo install --path tools/nano-cli
```

La herramienta usa el SDK del repositorio desde el que se instaló. Si lo mueves,
define `NANO_SDK_DIR` con la nueva ruta. `nano run` necesita además la imagen
live, que se construye una vez y de nuevo cuando cambia el sistema:

```powershell
cargo xtask iso live
```

## Crear una aplicación

```powershell
nano new hola
cd hola
nano package
nano run
```

```
hola/
  Cargo.toml   # depende solo de nano-sdk
  nano.toml    # manifiesto
  build.rs     # enlaza con el guion del SDK
  src/main.rs
  assets/      # recursos que viajan en el paquete
  README.md
```

| Orden | Qué hace |
|---|---|
| `nano new <nombre> [--template console\|desktop\|service\|game]` | Proyecto nuevo |
| `nano build [--target x86_64\|aarch64\|riscv64]` | Compila; sin `--target`, todas las de `nano.toml` |
| `nano package [--target …]` | Compila y escribe `dist/<id>_<versión>.nano` |
| `nano validate` | Manifiesto, ejecutables de cada arquitectura y paquete de `dist/` |
| `nano validate <archivo.nano>` | Forma, resúmenes y compatibilidad de un paquete |
| `nano run [--target …]` | Empaqueta una arquitectura, la copia a un disco nuevo (`dist/run.img`) y arranca QEMU |

`nano run` no instala por ti: imprime las dos órdenes que hay que escribir en
Nano OS. Si arranca el escritorio, pulsa `Esc` para ir a la consola.

### Plantillas

Las cuatro son aplicaciones de terminal; las tres últimas preparan la forma de
su tipo sin fingir lo que no existe.

| Plantilla | Hace hoy | Le falta al sistema |
|---|---|---|
| `console` | Texto, argumentos, una línea de entrada, código de salida | |
| `desktop` | Solo lo avisa | Ventanas, controles, eventos, gráficos |
| `service` | Peticiones tecleadas y parada controlada | Segundo plano, IPC, temporizadores |
| `game` | Juego por turnos con bucle principal | Gráficos, entrada sin bloquear, reloj, azar, audio |

## `nano.toml`

Una clave por línea: texto entre comillas, enteros y listas de textos. Una clave
desconocida es un error.

```toml
manifest = 1                 # versión de este formato
id = "com.ejemplo.hola"      # minúsculas, cifras, '-' y '.'
name = "Hola"
description = ""
author = ""
version = "0.1.0"
type = "console"             # console | desktop | service | game
min_nanoos = "0.2.0"
abi = 5
arch = ["x86_64", "arm64", "riscv64"]
modules = ["console"]        # console | files
runtimes = ["native"]
resources = ["assets"]       # archivos o carpetas del proyecto
permissions = []             # "files.read", "files.write", "display"
```

No hay dependencias entre aplicaciones: `modules` y `runtimes` son las
dependencias que el instalador comprueba.

## Usar el SDK

`no_std`, sin dependencias externas. Con `extern crate alloc;` funcionan `Vec`, `String` y `Box`: el asignador del SDK pide memoria al kernel y la devuelve.

```rust
#![no_std]
#![no_main]

nano_sdk::entry!(main);

fn main() -> u64 {
    nano_sdk::println!("hola");
    0 // código de salida
}
```

| Módulo | API | Notas |
|---|---|---|
| `console` | `print!`, `println!`, `write`, `read_line` | `read_line` devuelve `NoInput` con Ctrl+D o desde la ventana del escritorio |
| `fs` | `metadata`, `read_dir`, `read`, `write`, `append`, `remove`, `create_dir` | Rutas absolutas; `/0`, `/1`… son los volúmenes. `files.read` y `files.write` |
| `process` | `args`, `exit`, `yield_now` | |
| `memory` | `resize`, `alloc` | `try_reserve` devuelve error si la máquina no tiene tanta memoria |
| `display` | `open`, `fill`, `clear` | La pantalla entera; permiso `display`; de momento solo en x86-64 |
| `input` | `poll`, `wait` | Pulsaciones y ratón, mientras se tiene la pantalla; no avisa al soltar una tecla |
| `time` | `millis`, `sleep` | A saltos de 10 ms |

`files.read` permite listar, consultar y leer en **todos** los volúmenes, y
`files.write`, escribir: siempre con los permisos del usuario, y nunca en `EFI`,
`/N/etc` ni `/N/nano`. Solo valen en una aplicación instalada que los declare: un
ejecutable suelto de `/bin` recibe `Denied`. Al instalar, el sistema enseña los permisos y
pide confirmación.

`read(ruta, posición, búfer)` devuelve cuántos bytes copió (0 es el final);
`write(ruta, datos)` crea el archivo o sustituye todo su contenido; `append` añade al final, `remove`
borra un archivo o una carpeta vacía y `create_dir` crea una carpeta.

### Pendiente

Sin módulo en el SDK hasta que exista en el sistema: los recursos del paquete, procesos
 hijos, IPC, segundo plano, ventanas,
audio, red y azar. Pantalla, entrada y reloj existen en x86-64 (ABI 5); las ventanas no.

## Compilar para cada arquitectura

| `--target` | Target de Rust | En `nano.toml` y en el paquete |
|---|---|---|
| `x86_64` | `x86_64-unknown-none` | `x86_64` |
| `aarch64` o `arm64` | `aarch64-unknown-none-softfloat` | `arm64` |
| `riscv64` | `riscv64imac-unknown-none-elf` | `riscv64` |

El código de la aplicación es el mismo; lo propio de cada arquitectura está
dentro del SDK (`sys.rs`) y del guion de enlazado.

## Empaquetar e instalar

`nano package` genera un `.nano` ([formato](PACKAGES.es.md)). Cópialo a la raíz
de una memoria USB o disco FAT32 y en Nano OS:

```
nano install /1/hola_0.1.0.nano   # /0 en las live de ARM64 y RISC-V
nano list
nano run hola
nano remove hola
```

La herramienta no tiene instalador propio: comprueba el paquete con el mismo
código que el sistema (`crates/nano-pkg`).

## Depurar errores

| Mensaje | Causa |
|---|---|
| `build failed for …` | Falta el target: `rustup target add …` |
| `…: run \`nano build\` first` | No está compilada esa arquitectura |
| `nano.toml:N: …: unknown key` / `invalid value` | Manifiesto |
| `incompatible ABI version` | El sistema es más viejo que el SDK: actualízalo |
| `needs Nano OS x.y.z` | `min_nanoos` mayor que el sistema |
| `missing module …` | `modules` pide algo que no existe |
| `permission denied` | Falta `files.read`, o se ejecuta un binario suelto |
| `<id>: killed` | Fallo de memoria, `Ctrl+C` o, desde el escritorio, cerca de un segundo de CPU seguido |

`nano run` deja la consola serie en la terminal de Windows: ahí se ven las líneas
`NANO process.killed … address=…` con el motivo. Un `panic!` se imprime en la
terminal de la aplicación y termina con el código 101.

## Tutoriales

Los ejemplos están en `sdk/examples`. Cada uno se prueba igual:

```powershell
cd sdk/examples/hello
nano package
nano run
```

- **`hello`** (`nano.hello`): lo mínimo. Muestra un mensaje; `nano run
  nano.hello 3` termina con el código 3.
- **`calculator`** (`nano.calculator`): `nano run nano.calculator 6 x 7`. Lee los
  argumentos, comprueba desbordamientos y división por cero; código 2 si la
  entrada no vale y 1 si no se puede calcular.
- **`deep`** (`nano.deep`): usa 2 MiB de datos y 1 MiB de pila; comprueba que no hay topes
  fijos por programa.
- **`notes`** (`nano.notes`): `nano run nano.notes /0/notas/lista comprar pan` añade
  una línea (creando la carpeta) y enseña el archivo; `-d <ruta>` la borra.
- **`explorer`** (`nano.explorer`): `nano run nano.explorer /0` lista una
  carpeta; sin argumentos acepta `ls`, `cd`, `info`, `pwd` y `exit`. Muestra
  `read_line`, `fs` y el permiso `files.read`.

## Aislamiento

Cada aplicación es un proceso en modo usuario con su propio espacio de
direcciones, y solo puede hacer las llamadas permitidas. x86-64 exige firma (`cargo xtask app sign <archivo>`).
Falta: límites de disco y ASLR. Ver [aplicaciones](APPS.es.md).
