# Applications

[Castellano](APPS.es.md)

An application is a separate program: you build it on Windows with Cargo, copy it
to a disk and run it from the Nano OS terminal. Replacing it with another version
needs no kernel or ISO rebuild.

## Tools on Windows

```powershell
rustup target add x86_64-unknown-none aarch64-unknown-none-softfloat riscv64imac-unknown-none-elf
```

Testing needs QEMU, and the live image built once (`cargo xtask iso live`).

## Build, copy, run and replace `hello`

```powershell
cargo build --release -p hello --target x86_64-unknown-none
cargo xtask app put target\x86_64-unknown-none\release\hello
cargo xtask app run x86_64
```

In the Nano OS terminal (the desktop window, or the console after `Esc`):

```
hello
hello 3
```

The first ends with code 0 and the second with code 3.

To replace it, change `sdk/examples/hello/src/main.rs` and repeat `build` and
`app put`. The next `hello` runs the new version.

For ARM64 or RISC-V use their target and `app run arm64` or `app run riscv64`.
The disk (`build\apps.img`) serves one architecture at a time.

On real hardware, copy the executable into a `bin` folder of a FAT32 or exFAT USB
stick with Windows Explorer. To install, update and remove applications as packages, see [packages](PACKAGES.md).

## Where it looks

`name` is searched in `/0/bin`, `/1/bin`… (the `bin` folder of each volume).
A path containing `/` runs that file.

## Creating an application

Copy `sdk/examples/hello`, rename it and add it to the workspace. It needs:

- `nano-sdk` as its only dependency.
- The example's `build.rs`, which links with the SDK script.
- `#![no_std]`, `#![no_main]` and `nano_sdk::entry!(main)` with `fn main() -> u64`.

The SDK offers `print!`, `println!`, `args`, `exit` and `yield_now`.

## Executable format

Static ELF64 (`ET_EXEC`), with this subset:

- Linked at the user base: `0x4000_0000_0000` on x86-64 and `0x20_0000_0000` on
  ARM64 and RISC-V.
- `PT_LOAD` segments aligned to 4 KiB, none both writable and executable, no
  relocations or libraries.
- A `PT_NOTE` note named `NanoOS`, type 1, holding the ABI version.
- The file and the image take whatever memory the machine has, up to 256 MiB of address space; 32 KiB of stack.

## ABI

The contract lives in `nano-abi`: call numbers and registers, no Rust types.

| | number | arguments |
| --- | --- | --- |
| x86-64 (`int 0x30`) | `rax` | `rdi`, `rsi` |
| ARM64 (`svc #0`) | `x8` | `x0`, `x1` |
| RISC-V (`ecall`) | `a7` | `a0`, `a1` |

An application may only call `VERSION`, `EXIT`, `YIELD`, `WRITE` and `ARGS`. The
rest return `DENIED`. Errors are the highest `u64` values.

Each executable records `APP_ABI` (currently 1). The system accepts
`APP_ABI_MIN` to `APP_ABI`: adding calls raises the latter; an incompatible
change raises both. A version outside the range is rejected before loading.

## Isolation: what there is and what is missing

Each application runs in user mode in its own address space: a fault or an
endless loop ends the application, not the system.

Missing: application signatures (anything on the disk runs), users and
permissions, disk limits and ASLR.

## Limitations

- One application at a time, in the foreground; there is no `Ctrl+C`.
- It is killed after about a second of continuous CPU use.
- In the desktop window the output appears when it ends, cut at 1 KiB.
- No keyboard input, files, `alloc`, processes or IPC.

## Next phases

1. User input and files.
2. Memory (`alloc`), processes and IPC.
3. The `.nano` package: executable, resources and manifest (identifier, version,
   architecture, ABI and required modules), signed like today's packages, with
   install and uninstall.
4. Windows, graphics, audio and network. A `nano new | build | package | run` CLI.
