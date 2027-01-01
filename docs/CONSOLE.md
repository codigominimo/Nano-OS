# Console

[Castellano](CONSOLE.es.md)

The console lives in the kernel, so it works even if programs fail. It behaves like a Linux shell, with far less in it.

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
| Files | `ls [-l] [-a]`, `cd`, `pwd`, `cat`, `cp [-r]`, `mv`, `rm [-r] [-f]`, `mkdir [-p]`, `rmdir`, `touch`, `df`, `lsblk` |
| Text | `echo`, `head [-n N]`, `tail [-n N]`, `grep [-i] [-v] [-n] [-c]`, `wc [-l] [-w] [-c]`, `less` |
| Inspecting | `find [-name]`, `du [-s]`, `stat`, `hexdump`, `sha256sum` |
| Hardware and log | `lshw`, `lspci`, `lsusb`, `lsmod`, `rmmod` (administrators only), `dmesg`, `ausearch` ([security](SECURITY.md) events, administrators only), `date`, `uptime` |
| Users | `whoami`, `id`, `adduser [--admin]`, `chmod`, `chown`, `deluser`, `passwd`, `su`, `logout` |
| Network | `ip`, `ping [-c N]`, `nslookup`, `wget [-O file]` |
| System | `free`, `ps`, `uname`, `reboot`, `poweroff`, `exit`, `clear`, `history`, `help` |
| Applications | `nano install`, `list`, `run`, `remove` |

## Editor

`nano file` opens the file, or starts it if it does not exist.

| Key | Does |
|---|---|
| Arrows, Home, End | Move |
| Backspace, Delete | Erase |
| Ctrl+O | Save |
| Ctrl+X | Exit; asks if there are changes |
| Ctrl+K | Cut the line (consecutive cuts add up) |
| Ctrl+U | Paste what was cut |

It uses 80x24. It only types ASCII (anything else shows as `?` and is kept), has no search or undo, and opens up to 512 KiB. To edit a file called `install`, `list`, `run` or `remove`, type `nano ./list`: those words manage packages.

## Pipes and redirection

```
cat notes | grep -i nano | wc -l > count
echo "another line" >> notes
```

They work between file and text commands, not with `ps`, `free` or applications.

## Differences from Linux

- `/` holds the volumes: `/0`, `/1`… `df` lists them.
- `grep` searches for plain text, not regular expressions.
- There are no wildcards (`*`), variables or scripts.
- `date` shows the board clock as UTC and `uptime` how long programs have been running. `dmesg` keeps the last 64 KiB.
- `lshw` lists each PCI device with the driver that took it, `-` when none did; `lshw -v` adds where its registers are. USB, I2C and SPI devices are listed too, without saying who drives them. See [Nano Hardware](HARDWARE.md).
- `lspci` and `lsusb` show numbers, not names, and what was there at boot or plugged in since.
- Network commands block the machine until they end and Ctrl+C does not stop them. `wget` speaks plain HTTP only, and the file goes to the current folder (`-O -` shows it).
- `less` goes forward only: space for more, `q` to leave.

## Users

At first there is only `user`, an administrator with no password. `adduser ana` creates a normal user with a home folder `/N/home/ana` and asks for a password, which may be empty. Only administrators add, delete or change other users. `su` switches user (an administrator needs no password) and `exit` comes back. Once somebody has a password, the system asks `login:` at boot.

They are kept in `/N/etc/passwd` on the first volume, which on an installed system is the data partition (see [installation](INSTALL.md#data-partition)); passwords are stored as a salted hash.

## Permissions

Every file has an owner and a mode (`ls -l`). Home folders belong to their user and are private (700); everything else belongs to `root`, readable by all (755 folders, 644 files). Administrators can do anything. `chmod 600 file`, `chmod u+x,o-r file` (the owner or an administrator) and `chown ana file` (administrators) change it; `-R` covers a folder's contents. There are no groups: the middle digit is stored but not used.

The system keeps the changes in `/N/etc/permissions`, so they work on every file system, but only inside Nano OS: the disk read elsewhere shows everything. The terminal of the desktop does not ask for a login yet and acts as `user`.

## Verification

`cargo xtask console` installs a system and types these commands on x86-64, ARM64 and RISC-V at once. Editing, file, text, system (`lshw` included), network commands, users and permissions have passed on all three. Not every command is in that test: `lsusb`, `dmesg`, `less`, `tail`, `deluser`, `passwd`, `chown` and `nslookup`, among others, are only covered by host tests or not at all.
