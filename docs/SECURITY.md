# Nano Security — proposal

[Castellano](SECURITY.es.md)

**Status: phases 0 to 5 are done on x86-64; the rest is a proposal.** A protection counts as "done" only when a repeatable test proves it.

The analysis comes from reading the x86-64 and `nano-kernel` code. ARM64 and RISC-V were not reviewed in depth, and no gap was exploited to confirm it.

## What already exists (not to be rewritten)

| Mechanism | Scope |
|---|---|
| User-mode processes with their own address space | a fault ends the process, not the system |
| Read-only code, non-executable data, stack guards | kernel and programs |
| `files.read`, `files.write`, `display` permissions | applications only |
| Applications have no network or commands; they cannot write `EFI`, `/N/etc` or `/N/nano` | applications only |
| Ed25519 signatures on drivers, modules and catalog; older versions rejected | download, install and load |
| SHA-256 of each part of a `.nano` package | detects damage, not authorship |
| TLS 1.3 with a pinned server key | downloads |
| IOMMU | loadable drivers, where the machine has one |
| Users, salted passwords with 100,000 rounds, file permissions | console |
| Kernel log in memory (`dmesg`) | lost at power-off |

## Gaps and contradictions

By severity, as they were before phase 0 (1 is fixed on x86-64 and 2 where there is a random source):

1. **Services have no permission checks.** Restrictions apply to applications only. A service can open the display and then run any console command (`DISPLAY_OPEN` and `COMMAND`), message any process or take the network. `httpd` handles network data.
2. **Predictable TCP sequence numbers** (`0x4E410000 + n << 16`): connections can be spoofed.
3. **There is no capability model for processes.** The `Capability` in `module.rs` is a module dependency, not access control.
4. **Unlimited password guessing:** `login` and `su` have no limit or delay. With no users created, `user` is an administrator without a password.
5. **The network serves one connection at a time:** a slow client holds it for up to 5 s, and can repeat.
6. **Applications are unsigned:** anything on the disk runs.
7. **No root of trust:** without Secure Boot nothing verifies the loader or kernel; whoever can write the disk can change `passwd`, permissions, `PROFILES` or the system. No software check prevents this.
8. **No SMEP, SMAP or ASLR** (absent from the x86-64 code).
9. **Drivers run with full privilege.** Least privilege does not hold for them; the IOMMU only limits DMA.
10. **Contradicting documentation:** `users.rs` says there are no file permissions; `perms.rs` implements them.
11. **CPU and memory:** console applications have no CPU limit (on purpose) and can ask for all the memory.
12. **The Gaming profile is not defined.**

Today inbound traffic is nearly closed (ARP and TCP 80 only) and applications have no network: a per-process firewall will have little to control until sockets exist.

## Architecture

Three layers, one direction:

```text
response    security-ips
                |
analysis    security-ids   security-monitor
                |                |
detection   security-core: events, policy, capabilities  (kernel)
            audit, firewall, dos, bruteforce, integrity
```

- The **mechanism** lives next to what it protects: the network stack and login are in the kernel, so their filter and limits are too.
- A **module** is either a switchable policy (firewall, dos, bruteforce) or a user-mode service (monitor, ids, ips).
- The kernel emits events and never depends on upper layers: no cycles.

| Component | Where | Depends on | Does |
|---|---|---|---|
| security-core | kernel | — | events, policy, capability checks |
| security-audit | kernel | core | in-memory queue and chained log on disk |
| security-firewall | kernel | core, audit | inbound denied unless declared; outbound per process |
| security-bruteforce | kernel | core, audit | growing delay and temporary lock |
| security-dos | kernel | firewall | rates, concurrent connections, CPU and RAM quotas |
| security-integrity | kernel | core, audit | signatures and hashes of files and modules |
| security-monitor | service | audit | state and alerts |
| security-ids | service | monitor | anomalous patterns; read only |
| security-ips | service | ids | temporary responses |
| security-web | service | firewall, ids | HTTP rules; once there is a server to protect |
| security-vault | service | core, integrity | encrypted secrets |

## Interfaces

```rust
pub struct Event { pub at_ms: u64, pub kind: Kind, pub severity: Severity,
                   pub pid: u32, pub source: [u8; 16], pub value: u64 }

pub enum Verdict { Allow, Deny }

// kernel: the single decision point
pub fn check(subject: Pid, action: Action) -> Verdict;
pub fn emit(event: Event);              // never blocks

// responses the IPS may request; all of them expire
pub enum Response { BlockSource { ip: [u8; 4], seconds: u32 },
                    Throttle { pid: u32, percent: u8, seconds: u32 },
                    Stop { pid: u32 } }
```

- **Phase 0:** service capabilities (network, display, commands, model and whom they may message) are a table in the kernel, `nano-kernel/src/security.rs`. What follows is the target.
- **Capabilities:** `net.listen:<port>`, `net.connect`, `ipc:<service>`, `display`, `console.command`, `security.read`, `security.respond`. The **signed** manifest declares them; anything undeclared is denied.
- **New calls:** `SEC_EVENT` (read, needs `security.read`) and `SEC_RESPOND` (needs `security.respond`).
- **Policy:** `/N/etc/security`, `key = value` text, writable by administrators only.

## Failing safely

- Unreadable policy: the last valid one stays, or else the built-in one.
- IDS or IPS down: the firewall stays and blocks expire on their own.
- Log full or disk errors: lost events are counted; no service stops.
- The local console, serial port and gateway are never blocked automatically.
- No limits are imposed on applications by default: quotas are enabled by policy.

**Logs:** each entry carries the hash of the previous one. This detects edits and gaps, but not someone with disk access rewriting the whole chain; that needs the last hash anchored elsewhere (remote server) or in a TPM.

## Macro modules

| Profile | Includes | Optional |
|---|---|---|
| Base | core, audit, integrity | — |
| Core | Base, firewall, bruteforce | monitor |
| Desktop | Core, monitor | vault |
| Server | Core, dos, monitor | ids, ips, web, vault |
| Gaming | Core (to be defined with the profile) | — |
| AI | Core, dos (quotas) | vault |

## Resource budget

Targets to verify, not measurements:

| Component | Maximum RAM | CPU |
|---|---|---|
| core + audit | 64 KiB | none when idle |
| firewall + dos + bruteforce | 32 KiB | one pass over up to 32 rules per packet |
| integrity | 16 KiB | only at load or on request |
| monitor | 128 KiB | under 1% when idle |
| ids + ips | 512 KiB | under 2% when idle |

Source tables have a fixed size and drop the oldest entry. No new dependencies: `sha2` and `ed25519-dalek` are already there.

## Phased plan

x86-64 first; ARM64 and RISC-V must keep compiling and stay pending. Logic goes in `nano-kernel` so it can be shared.

| Phase | Content | Acceptance |
|---|---|---|
| 0 ✅ x86-64 | Capabilities for services; random TCP sequence | in QEMU, a service without permission gets `Denied` and the network still answers; on the host, sequences follow no pattern |
| 1 ✅ x86-64 | security-core and audit; `ausearch` command | every denial and wrong password leaves an event; a flood does not exhaust memory |
| 2 ✅ x86-64 | firewall, bruteforce, dos | undeclared port: no answer; delay after 5 failures; another client is served despite a slow one (host); legitimate traffic passes (QEMU) |
| 3 ✅ x86-64 | integrity: application signing and log on disk | unsigned package rejected (QEMU); an edited line or a deleted log detected (QEMU) |
| 4 ✅ x86-64 | monitor, quotas and Server profile | installing `server` brings the essentials and removing it takes them away; a process with a quota does not exceed it |
| 5 ✅ x86-64 | ids and ips | a simulated scan and brute force raise an alert and an expiring block; normal traffic causes no block |
| 6 ✅ x86-64 | vault and web | first need encryption with a protected key, several TCP connections and a real web server |

Phase 3 changes how applications are installed and needs a decision on who signs. SMEP and SMAP can go into phase 0 or 1.

Left from phase 0: ARM64 and RISC-V do not check capabilities. Without RDRAND or `virtio-rng` the TCP sequence only varies with the clock.

Phase 1: 256 events in memory, lost at power-off; consecutive repeats are counted once. Only an administrator sees them. On ARM64 and RISC-V only passwords and file permissions are recorded. Configurable policy is not done.

Phase 2: a slow connection is dropped after one second if another waits (5 s once it sent its request); 32 connections per source every 10 s; the password delay is shared by all accounts, from 2 s to 5 min, and is forgotten at reboot. Outbound control per process (applications have no network), configurable policy and CPU and RAM quotas (phase 4) are missing.

Phase 3: applications are signed with the key that already signs drivers and catalog (`cargo xtask app sign`). The signature covers the manifest, which holds each file's hash, and is checked at install and at run; loose binaries in `/bin` need it too. The log is `/0/nano/security.log` (first volume), written before each command and every minute, and `ausearch -v` checks it. Each 64 KiB piece read again while the application runs must match the one seen at start (tested on the host). Cutting or rewriting the log is noticed through an anchor in a UEFI variable (line count and last hash), updated every time the disk is written (before each command and, without commands, every minute); `ausearch -r` accepts the current log. In a live session the log stays in memory only: nothing is written to the disks or the firmware. It does not protect against whoever controls the kernel or firmware: no software can from the same machine. What narrows it, not done, is Secure Boot with own keys (stops the kernel being replaced), a TPM (records what booted) and sending the log to another machine (what was sent cannot be erased). To call the firmware, its runtime code is left writable and executable, and this is untested on real hardware.

Phase 4: quotas limit applications only and none exists by default. An administrator writes them in `/0/etc/security` (first volume): `quota.<id>.memory = <KiB>` and `quota.<id>.cpu = <seconds>`, `*` for all; they are read when the application starts. Memory counts its frames (page tables may exceed it by a few) and CPU the seconds run in user mode. The monitor is the `secmon` service, part of the `server` profile: it writes to the system log service and application denials, password and network blocks, bad signatures, changes and cuts, and quotas. It keeps no state of its own and responds to nothing (phase 5). ARM64 and RISC-V have no quotas or alerts.

Phase 5: the `ids` macro-module installs `secids` and `secmon`. `secids` gets from the kernel the attempts on closed ports (`SEC_PROBE`) and, when one source tries 8 different ones within 10 s, asks to ignore it for 60 s (`SEC_BLOCK`, 10 min at most). The gateway and this machine are never blocked; without `secids` the firewall works as before. Detection and response live in one service. Brute force needs no new response: there is no network login, and the console one is already slowed and reported (phase 2); the local console is never blocked. Slow scans or ones spread over several sources are not detected, and a forged source can get another host of the network blocked for a minute. No ARM64 or RISC-V.

Phase 6: the network serves up to 8 TCP connections at once, 4 at most per source, and still hands requests over one at a time; a stalled connection does not delay the others. `httpd` serves the files of `/0/www` (first volume) with no size limit: the kernel reads them as the client receives them, within its window. Web rules: only `GET` and `HEAD`; paths without `..`, hidden files, `%` codes or odd characters, checked again by the kernel (host and QEMU x86-64). HTTP only, unencrypted; ASCII names only; no congestion control; ARM64 and RISC-V only serve the fixed pages. `vault set|get|list|rm` keeps each user's secrets in `/0/nano/<user>.vault`, encrypted with AES-256-GCM; the key comes from a password asked every time and never stored: without it nothing is recovered. Names and values are encrypted; each failed attempt is logged (`vault-failed`) and delays the next (host and QEMU x86-64). The key is derived with Argon2id (7 MiB, 5 passes), so each password tried costs that memory; vaults made before (SHA-256) still open and are converted the next time they are used. Limits: whoever takes the file can still try passwords, only more slowly, so a long one matters; on a machine with too little free memory (about 128 MiB are needed, as the kernel heap is a sixteenth of it) the vault does not open; it can be deleted or rolled back to an older copy; the kernel sees the password and the secrets; password and values are ASCII only; programs cannot read the vault; without a hardware random source (RDRAND) nothing can be saved.

Remote log: with `log.remote = a.b.c.d[:port]` in `/0/etc/security` (port 514 by default), every line saved to the log is also sent to that machine as a syslog datagram, with its chain hash, so what was sent cannot be erased from here (host and QEMU x86-64). Limits: UDP without confirmation, encryption or authentication, so lines can be lost, read or forged on the way; a gap shows in the chain only to whoever checks it; lines go out before each command and at least every minute, not instantly; nothing is sent from a live session, without a system volume or without network.

**Tests:** each phase has host tests (policy, filter, counters, chain, with malformed input) and QEMU cases that attempt the attack and also check that legitimate use still works.

## Out of scope

Signature-based malware detection, disk encryption, own Secure Boot and protection against physical access.
