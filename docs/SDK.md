# Nano SDK and the `nano` tool

[Castellano](SDK.es.md)

Application development from Windows: create, build, package and test, without
touching the kernel or rebuilding the ISO.

## Set up Windows

You need Rust (with `rustup`), this repository and, to test, QEMU.

```powershell
rustup target add x86_64-unknown-none aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
cargo install --path tools/nano-cli
```

The tool uses the SDK of the repository it was installed from; set
`NANO_SDK_DIR` if you move it. `nano run` also needs the live image, built once
and again when the system changes:

```powershell
cargo xtask iso live
```

## Create an application

```powershell
nano new hello
cd hello
nano package
nano run
```

A project is `Cargo.toml` (depends only on `nano-sdk`), `nano.toml` (manifest),
`build.rs`, `src/main.rs`, `assets/` and `README.md`.

| Command | What it does |
|---|---|
| `nano new <name> [--template console\|desktop\|service\|game]` | New project |
| `nano build [--target x86_64\|aarch64\|riscv64]` | Build; without `--target`, every arch in `nano.toml` |
| `nano package [--target …]` | Build and write `dist/<id>_<version>.nano` |
| `nano validate` | Manifest, executables and the package in `dist/` |
| `nano validate <file.nano>` | Layout, digests and compatibility of a package |
| `nano run [--target …]` | Package one arch, copy it to a fresh disk and start QEMU |

`nano run` does not install for you: it prints the two commands to type. If the
desktop starts, press `Esc` for the console.

All templates are terminal applications. `desktop` only says windows are not
available; `service` handles typed requests in the foreground; `game` is a
turn-based loop. Background execution, IPC, graphics, windows, timers,
randomness and audio do not exist for applications yet.

## `nano.toml`

One key per line: quoted text, integers and lists of text. Unknown keys are
errors.

```toml
manifest = 1
id = "com.example.hello"
name = "Hello"
description = ""
author = ""
version = "0.1.0"
type = "console"             # console | desktop | service | game
min_nanoos = "0.2.0"
abi = 5
arch = ["x86_64", "arm64", "riscv64"]
modules = ["console"]        # console | files
runtimes = ["native"]
resources = ["assets"]
permissions = []             # "files.read", "files.write", "display"
```

## SDK

`no_std`, no external dependencies. With `extern crate alloc;`, `Vec`, `String` and `Box` work: the SDK allocator asks the kernel for memory and returns it.

| Module | API | Notes |
|---|---|---|
| `console` | `print!`, `println!`, `write`, `read_line` | `read_line` returns `NoInput` on Ctrl+D or from the desktop window |
| `fs` | `metadata`, `read_dir`, `read`, `write`, `append`, `remove`, `create_dir` | Absolute paths; `/0`, `/1`… are the volumes. `files.read` and `files.write` |
| `process` | `args`, `exit`, `yield_now` | |
| `memory` | `resize`, `alloc` | `try_reserve` returns an error if the machine has not enough memory |
| `display` | `open`, `fill`, `clear` | The whole screen; `display` permission; x86-64 only for now |
| `input` | `poll`, `wait` | Key presses and mouse, while holding the screen; no key releases |
| `time` | `millis`, `sleep` | 10 ms steps |

`files.read` lists, stats and reads **every** volume, and `files.write` writes:
always with the user's permissions, and never in `EFI`, `/N/etc` or `/N/nano`.
They only work in an installed application that declares them, and installing shows them
and asks for confirmation.

`read(path, offset, buffer)` returns how many bytes it copied (0 is the end);
`write(path, data)` creates the file or replaces all of it; `append` adds to the end, `remove`
deletes a file or an empty folder and `create_dir` makes a folder.

Pending: package resources, child processes, IPC, background execution, windows,
audio, network and randomness. Screen, input and clock exist on x86-64 (ABI 5); windows do not.

## Architectures

| `--target` | Rust target | In `nano.toml` |
|---|---|---|
| `x86_64` | `x86_64-unknown-none` | `x86_64` |
| `aarch64` or `arm64` | `aarch64-unknown-none-softfloat` | `arm64` |
| `riscv64` | `riscv64imac-unknown-none-elf` | `riscv64` |

## Install on Nano OS

Copy the `.nano` ([format](PACKAGES.md)) to the root of a FAT32 disk or USB
drive:

```
nano install /1/hello_0.1.0.nano   # /0 in the ARM64 and RISC-V live images
nano list
nano run hello
nano remove hello
```

The tool has no installer of its own: it checks packages with the same code as
the system (`crates/nano-pkg`).

## Debugging

| Message | Cause |
|---|---|
| `build failed for …` | Missing target: `rustup target add …` |
| `…: run \`nano build\` first` | That arch is not built |
| `unknown key` / `invalid value` | Manifest |
| `incompatible ABI version` | The system is older than the SDK |
| `needs Nano OS x.y.z` | `min_nanoos` is newer than the system |
| `missing module …` | `modules` asks for something that does not exist |
| `permission denied` | No `files.read`, or a loose executable |
| `<id>: killed` | Memory fault, `Ctrl+C` or, from the desktop, about a second of continuous CPU |

The serial console in the Windows terminal shows `NANO process.killed` with the
reason. A `panic!` prints in the terminal and exits with code 101.

## Tutorials

In `sdk/examples`; run `nano package` and `nano run` inside each.

- `hello` (`nano.hello`): a message and an exit code (`nano run nano.hello 3`).
- `calculator` (`nano.calculator`): `nano run nano.calculator 6 x 7`; checks
  overflow and division by zero.
- `deep` (`nano.deep`): uses 2 MiB of data and 1 MiB of stack; checks there are no fixed per-program limits.
- `notes` (`nano.notes`): `nano run nano.notes /0/notes/list buy bread` appends a line
  (creating the folder) and shows the file; `-d <path>` deletes it.
- `explorer` (`nano.explorer`): `nano run nano.explorer /0` lists a folder;
  without arguments it takes `ls`, `cd`, `info`, `pwd` and `exit`.

## Isolation

Each application is a user-mode process with its own address space and can only make the allowed calls. x86-64 requires a signature (`cargo xtask app sign <file>`). Missing: disk limits and ASLR. See [applications](APPS.md).
