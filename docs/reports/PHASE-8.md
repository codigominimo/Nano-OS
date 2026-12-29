# Phase 8 — software desktop

**English** · [Castellano](PHASE-8.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Delivered

- Linear framebuffer left by the firmware (GOP), mapped only in the process that asks for it.
- PS/2 keyboard and mouse by polling; the controller is initialized when the screen is opened.
- `DISPLAY_OPEN` and `INPUT_WAIT` calls (ABI version 3).
- `nano-gui`: own font, a window that can be dragged and closed, cursor and repainting only of what changes, without a screen copy. No `unsafe`, tested on the host.
- `desktop` program outside the kernel and `desktop` macromodule (`logger` + `desktop`).

## Usage

```powershell
cargo xtask desktop
```

Opens a QEMU window. Type, drag by the title bar, close with the X; `Esc` exits.

## Tests run (QEMU 11.1.0, q35, 256 MiB, TCG, 1280×800)

`cargo xtask test`: exit code 0. 62 unit tests (56 of `nano-kernel`, 3 of `nano-gui`, 3 of `xtask`), those of earlier phases and:

| Test | Checks |
|---|---|
| `gui::installs-the-desktop` | Installs the macromodule on an empty disk |
| `gui::window-keyboard-and-mouse` | From that disk: type, delete, move the mouse, drag, close and exit |

At every step the QEMU screenshot matches the model pixel by pixel. One is left in `build/desktop.png`. `cargo clippy -- -D warnings` (host and UEFI): no warnings.

`cargo xtask desktop` (the interactive window) **has not been run**: the tests use QEMU without a window.

## Measurements

| Measure | Phase 7 | Phase 8 |
|---|---|---|
| EFI (bytes) | 143,360 | 146,944 |
| ISO (bytes) | 202,752 | 206,848 |
| Kernel image in RAM (KiB) | 316 | 316 |
| Free RAM at the end, no desktop (KiB) | 254,468 | 254,468 |
| `boot.kernel_us`, median (min–max) | 60,429 (53,026–65,053) | 51,692 (49,697–52,482) |

The `desktop` program takes 11,264 bytes. The screen (4,000 KiB) is device memory. Input latency and repaint time were not measured. Identical ISO after `cargo clean` (SHA-256 `4E1FCC3D…750467`).

## Limits

- A single window and a single graphical program: no compositor or window API for other processes.
- The resolution is whatever the firmware leaves.
- PS/2 only (no USB or virtio-input), US keyboard layout, no uppercase, wheel or extended keys.
- The font only has uppercase, digits and `. , : -`; other signs come out blank.
- Polled on every 10 ms tick.
- Screen and PS/2 drivers are in `nano-boot`, not manager modules.
- The uncached screen mapping may be slow on real hardware, where it has not been tested.
