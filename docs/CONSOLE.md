# Console

[Castellano](CONSOLE.es.md)

The console lives in the kernel, so it works even if programs fail. It behaves like a Linux shell, with far less in it.

## Nano Console

The prompt is `user@nanoos:~$ `: user in green, directory in blue, `~` for your home. Messages carry `[ OK ]`, `[INFO]`, `[WARN]` or `[ERROR]`. Colours are ANSI sequences, so the serial port and the screen show the same; `dmesg` keeps plain text. The palette lives in `crates/nano-abi/src/style.rs`. On x86-64 the screen hides the technical `NANO ...` boot lines (failures are shown as errors); the serial port and `dmesg` keep them all.

## Line editing

| Key | Does |
|---|---|
| Left, Right, Home, End | Move in the line |
| Backspace, Delete | Erase |
| Up, Down | Previous and next line of the history (100 lines) |
| Tab | Completes a command or a path; lists the options if there are several |
| Ctrl+C | Drops the line, or stops an application that is waiting for input |
| Ctrl+U | Empties the line |
| Ctrl+L | Clears the screen |

An application that computes without stopping is ended by the CPU time limit.

## Commands

`help` lists them and `help <command>` shows how to use one.

| Area | Commands |
|---|---|
| Files | `edit`, `ls [-l] [-a]`, `cd`, `pwd`, `cat`, `cp [-r]`, `mv`, `rm [-r] [-f]`, `mkdir [-p]`, `rmdir`, `touch`, `df`, `lsblk` |
| Text | `echo`, `head [-n N]`, `tail [-n N]`, `grep [-i] [-v] [-n] [-c]`, `wc [-l] [-w] [-c]`, `less` |
| Comparing and packing | `sort [-r] [-n] [-u] [-f]`, `uniq [-c] [-d] [-u] [-i]`, `diff [-u] [-q]`, `tar -c\|-x\|-t [-v] -f archive [-C dir]` |
| Help | `help`, `man <command>` |
| Inspecting | `find [-name]`, `du [-s]`, `stat`, `hexdump`, `sha256sum` |
| Hardware and log | `lshw`, `lspci`, `lsusb`, `lsmod`, `rmmod` (administrators only), `dmesg`, `ausearch` ([security](SECURITY.md) events, administrators only), `date`, `uptime` |
| Users | `whoami`, `id`, `adduser [--admin]`, `chmod`, `chown`, `deluser`, `passwd`, `su`, `logout` |
| Network | `ip`, `ping [-c N]`, `nslookup`, `wget [-O file]` |
| Services | `systemctl [status|start|stop|restart name]`, `kill <pid>` (administrators only, except to look) |
| System | `loadkeys [es|us]`, `sh`, `free`, `ps`, `uname`, `setup-nano` (live session only), `reboot`, `poweroff`, `exit`, `clear`, `history`, `help` |
| Applications | `nano install`, `list`, `run`, `remove` |

## Editor

`edit file` opens the file, or starts it if it does not exist.

| Key | Does |
|---|---|
| Arrows, Home, End | Move |
| Backspace, Delete | Erase |
| Ctrl+O | Save |
| Ctrl+X | Exit; asks if there are changes |
| Ctrl+K | Cut the line (consecutive cuts add up) |
| Ctrl+U | Paste what was cut |

It uses 80x24. It types UTF-8 (anything else shows as `?` and is kept), has no search or undo, and opens up to 512 KiB.

## Pipes and redirection

```
cat notes | grep -i nano | wc -l > count
echo "another line" >> notes
```

They work between file and text commands, not with `ps`, `free` or applications.

## Several commands, variables and scripts

```
mkdir /0/copy && cp *.txt /0/copy || echo "failed"
name=report; echo $name $USER > /0/$name
sh backup.sh today
```

| Type | It does |
|---|---|
| `a; b` | Runs `a`, then `b` |
| `a && b`, `a \|\| b` | `b` only if `a` succeeded, or only if it failed |
| `*`, `?` | The files that match, sorted; hidden ones only if you type the dot. With none, the word stays as typed |
| `NAME=value`, `$NAME` | Variables; also `$USER`, `$HOME`, `$PWD` and `$?` (0 if the last command succeeded) |
| `sh file [arguments]` | Runs its lines, with `$1`, `$2`… and `$#` |
| `# …` | Comment |

Single quotes keep everything as typed; double quotes only replace variables. Ctrl+C stops what is left when it kills an application or is pressed at a question. A line or script runs at most 10,000 commands.

## Services

Services are the programs that start with the system (`httpd`, `logger`…). `systemctl` lists them with their state, `ps` shows their number, and `systemctl stop`, `start` and `restart` (or `kill`) stop and reopen them; rebooting brings them all back. `systemctl status` leaves `True` at 3 if it is stopped. x86-64 only.

## Keyboard

`loadkeys es` or `loadkeys us` changes the layout at once and saves it in `/0/etc/keyboard`; `loadkeys` alone says which is set. The screen draws the Spanish letters; other non-ASCII signs show as `?`. FAT32 does not take names with ñ or accents.

## Differences from Linux

- `/` holds the volumes: `/0`, `/1`… `df` lists them.
- `tar` does not compress (no `-z`) and keeps names and contents, not owners, modes or times; archives are ustar, which Linux reads. `sort` orders by bytes and has no `-k`. `man` pages are short and not paged.
- `grep` searches for plain text, not regular expressions.
- The shell has no `if`, `for`, functions, `$(…)`, `export` or `~`; `sh` cannot be redirected.
- `date` shows the board clock as UTC and `uptime` how long programs have been running. `dmesg` keeps the last 64 KiB.
- `lshw` lists each PCI device with the driver that took it, `-` when none did; `lshw -v` adds where its registers are. USB, I2C and SPI devices are listed too, without saying who drives them. See [Nano Hardware](HARDWARE.md).
- `lspci` and `lsusb` show numbers, not names, and what was there at boot or plugged in since.
- Network commands block the machine until they end; Ctrl+C stops them (not on ARM64 or RISC-V). There are no background jobs (`&`). `wget` speaks plain HTTP only, and the file goes to the current folder (`-O -` shows it).
- `less` goes forward only: space for more, `q` to leave.

## Users

At first there is only `user`, an administrator with no password. `adduser ana` creates a normal user with a home folder `/N/home/ana` and asks for a password, which may be empty. Only administrators add, delete or change other users. `su` switches user (an administrator needs no password) and `exit` comes back. Once somebody has a password, the system asks `login:` at boot.

They are kept in `/N/etc/passwd` on the first volume, which on an installed system is the data partition (see [installation](INSTALL.md#data-partition)); passwords are stored as a salted hash.

## Permissions

Every file has an owner and a mode (`ls -l`). Home folders belong to their user and are private (700); everything else belongs to `root`, readable by all (755 folders, 644 files). Administrators can do anything. `chmod 600 file`, `chmod u+x,o-r file` (the owner or an administrator) and `chown ana file` (administrators) change it; `-R` covers a folder's contents. There are no groups: the middle digit is stored but not used.

The system keeps the changes in `/N/etc/permissions`, so they work on every file system, but only inside Nano OS: the disk read elsewhere shows everything. The terminal of the desktop does not ask for a login yet and acts as `user`.

## Verification

`cargo xtask console` installs a system and types these commands on x86-64, ARM64 and RISC-V at once. Editing, file, text, system (`lshw` included), network commands, users and permissions have passed on all three. Not every command is in that test: `lsusb`, `dmesg`, `less`, `tail`, `deluser`, `passwd`, `chown` and `nslookup`, among others, are only covered by host tests or not at all.
