# Phase 7 — network and first macromodule (Server)

**English** · [Castellano](PHASE-7.es.md)

> Report written when the phase closed. For the current state see the [roadmap](../ROADMAP.md) and [hardware](../HARDWARE.md).

## Delivered

- `virtio-net` driver as a module (only if there is a card); the virtio transport accepts several queues.
- ARP, IPv4 and a minimal passive TCP in `nano-kernel` (`net`), without `unsafe` or dependencies, tested on the host.
- `NET_RECEIVE` and `NET_REPLY` calls (ABI version 2). With no work, the CPU halts with `hlt`.
- HTTP outside the kernel: the `httpd` program serves static content.
- Declarative macromodules (`profile`): `server` = `logger` + `httpd`; `monitor` = `logger` + `beacon`.
- The installer copies only the chosen packages. A maintenance medium removes a macromodule and keeps what is shared.

## Usage

```powershell
cargo xtask serve
```

Serves at <http://127.0.0.1:8080/> without installing. `cargo xtask installer server monitor` generates the installer ISO.

## Tests run (QEMU 11.1.0, q35, 256 MiB, TCG)

`cargo xtask test` passes fully: 53 kernel unit tests, 3 of `xtask`, those of earlier phases and:

| Test | Checks |
|---|---|
| `net::installs-two-macromodules` | The shared package is installed once |
| `net::serves-http-from-disk` | Requests from the host: 200, 404 and 3000 bytes in several segments |
| `net::removal-keeps-the-shared-package` | Removing `monitor` keeps `logger` and `server` still serves |
| `net::without-network-card` | The server exits and the boot finishes |
| `net::removing-the-last-leaves-the-base` | The disk boots without programs |
| `net::removal-ignores-other-disks` | Does not write to someone else's disk |

Also, `cargo xtask serve` answered 200 to a request from the host. `cargo clippy -- -D warnings` (host and UEFI): no warnings.

## Measurements

| Measure | Phase 6 | Phase 7 |
|---|---|---|
| EFI (bytes) | 129,024 | 143,360 |
| ISO (bytes) | 188,416 | 202,752 |
| Kernel image in RAM (KiB) | 304 | 316 |
| Free RAM at the end, no card (KiB) | 254,480 | 254,468 |
| `boot.kernel_us`, median (min–max) | 54,941 (53,264–55,439) | 60,429 (53,026–65,053) |

The `virtio-net` module takes 57,632 bytes (declares 64 KiB). The boot ranges overlap: with five samples the difference cannot be attributed. Identical ISO after `cargo clean` (SHA-256 `076F386E…E2FCC5`). Network latency and throughput were not measured.

## Limits

- One connection at a time, port 80 only and a single process can use the network.
- Request of 1 KiB and response of 4 KiB at most. The content is inside the program: there is no file system.
- TCP without congestion control, ignoring the peer's window and with 536-byte segments. Against a hostile network it is neither audited nor fuzzed.
- Fixed IP `10.0.2.15` (QEMU user network): no DHCP, DNS, ICMP or TLS.
- The card is polled on every 10 ms tick; no interrupts.
- With a server running, the boot does not reach `NANO READY`.
- Removal is **not atomic**: a cut during writing can leave the disk unbootable. A macromodule cannot be added to an already installed disk.
- Macromodules are defined in the kernel, not in packages; services are located by process number (`logger` is 1).
- Whoever boots the maintenance medium modifies the disk without confirmation.
- Not tested on real hardware.
