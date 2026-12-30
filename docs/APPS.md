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

On x86-64, sign it first: `cargo xtask app sign target\x86_64-unknown-none\release\hello`.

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

With `nano new`: the guide, manifest and API are in [SDK](SDK.md).

## Executable format

Static ELF64 (`ET_EXEC`), with this subset:

- Linked at the user base: `0x4000_0000_0000` on x86-64 and `0x20_0000_0000` on
  ARM64 and RISC-V.
- `PT_LOAD` segments aligned to 4 KiB, none both writable and executable, no
  relocations or libraries.
- A `PT_NOTE` note named `NanoOS`, type 1, holding the ABI version.
- Programs are loaded from disk page by page as they are used, so they need not fit in memory: read-only pages (code and constants) are dropped and read again when memory runs short; written data stays. The image takes up to 32 GiB of address space; an application can ask for more memory while it runs (62 GiB of address space on ARM64 and RISC-V, 446 GiB on x86-64), as much as the machine has free; the stack starts at 32 KiB and grows as it is used, up to 256 MiB, while 1/16 of memory stays free.

## ABI

The contract lives in `nano-abi`: call numbers and registers, no Rust types.

| | number | arguments |
| --- | --- | --- |
| x86-64 (`int 0x30`) | `rax` | `rdi`, `rsi`, `rdx` |
| ARM64 (`svc #0`) | `x8` | `x0`, `x1`, `x2` |
| RISC-V (`ecall`) | `a7` | `a0`, `a1`, `a2` |

An application may only call `VERSION`, `EXIT`, `YIELD`, `WRITE`, `ARGS` and,
since ABI 2, `READ_LINE`, `STAT` and `LIST`; since ABI 3, `READ_FILE`,
`WRITE_FILE`, `APPEND_FILE`, `REMOVE` and `MKDIR`; since ABI 4, `MEMORY`; since ABI 5, `CLOCK`, `SLEEP`, `DISPLAY_OPEN`, `INPUT_WAIT` and `INPUT_POLL`, the last three with the `display` permission and only on x86-64 for now. `STAT`, `LIST` and `READ_FILE` need `files.read`, and the other
four need `files.write`. Anything else returns `DENIED`. Errors are the highest `u64` values.

Each executable records `APP_ABI` (today 5). The system accepts
`APP_ABI_MIN` to `APP_ABI`: adding calls raises the latter; an incompatible
change raises both. A version outside the range is rejected before loading.

## Isolation: what there is and what is missing

Each application runs in user mode in its own address space: a fault or an
endless loop ends the application, not the system.

There are three permissions, `files.read`, `files.write` and `display`, declared in the manifest and accepted at installation.
No application writes to `EFI`, `/N/etc` or `/N/nano`, even if its user can. Missing:
application signatures on ARM64 and RISC-V (x86-64 only installs and runs [signed](SECURITY.md) ones), disk limits and ASLR. Applications run as the logged-in user, so `STAT` and `LIST` obey [file permissions](CONSOLE.md#permissions).

## Limitations

- One application at a time, in the foreground; `Ctrl+C` ends it at any time.
- One started from the console has no CPU time limit; one that a system program started (the desktop window) is killed after about a second of CPU in a row.
- In the desktop window the output appears when it ends, cut at 1 KiB.
- Line input only comes from the console, not from the desktop.
- No child processes or IPC. Appending writes only what is new (except to sparse ext files and very small NTFS ones, which are rewritten).

## Next phases

1. Processes and IPC (dynamic memory is done).
2. Signed `.nano` packages (done on x86-64).
3. Windows, audio and network (the whole screen, keyboard and mouse are done on x86-64).
