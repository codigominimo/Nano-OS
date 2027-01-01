# Application packages

[Castellano](PACKAGES.es.md)

A `.nano` file is one application: a manifest, one program per architecture and optional resources. Installed, it is still that one file.

## Try it

```powershell
cargo xtask app pack calculator
cargo xtask app pack calculator 1.1.0
cargo xtask app put build\nano.calculator_1.0.0.nano
cargo xtask app put build\nano.calculator_1.1.0.nano
cargo xtask iso live
cargo xtask app run x86_64
```

In the Nano OS terminal (`arm64` and `riscv64` work the same way):

```
nano install /0/nano.calculator_1.0.0.nano
nano list
nano run nano.calculator 2 + 3
reboot
nano run nano.calculator 6 x 7
nano install /0/nano.calculator_1.1.0.nano
nano remove nano.calculator
```

`app run` starts QEMU with `-no-reboot`: after `reboot`, run it again. The disk keeps what you installed.

`df` lists the volumes. In the x86-64 live session `/0` is in memory and the application disk is `/1`: use `/1/` there instead of `/0/`.

If the application asks for permissions, `nano install` shows them and asks `[y/N]`;
any answer but `y` cancels. Where it cannot ask (the desktop terminal, or with pipes
or redirection) it refuses, except with `nano install -y`.

## Format

`NANOAPP1`, the manifest length (u32, little endian), the manifest and then the files it declares, in order:

```
id=nano.calculator
version=1.0.0
abi=3
runtime=native
requires=console
name=Nano Calculator
min_os=0.2.0
exec=x86_64 <bytes> <sha256>
exec=arm64 <bytes> <sha256>
res=help.txt <bytes> <sha256>
```

The installer rejects: a file that is not a package, truncated or with extra bytes; an invalid id or version; a resource name that leaves the package; a digest that does not match; another ABI; a runtime other than `native`; a module the system does not provide (today `console` and `files`); an unknown permission; a `min_os` newer than the system; and a package without a program for this machine.

`name`, `description`, `author`, `type`, `min_os` and `permissions` (`files.read` and `files.write`) are optional. Build packages with `nano package` ([SDK](SDK.md)).

A Java application will declare `runtime=java…`. There is no JVM yet, so it is rejected.

## Where things go

| Path on the volume | Content |
|---|---|
| `/N/nano/apps/<id>_<version>.nano` | The application. It is its own record: the installer writes and deletes nothing else of the application |
| `/N/home/<user>/.local/share/<id>/` | Personal data of the user who installed it. Kept by `nano remove` |

Packages are read, checked and copied in 1 MiB pieces; nothing of the package has to stay in memory, and the program is [loaded as it runs](APPS.md). An interrupted copy is not listed and the next `nano install` replaces it, so a failed install or upgrade leaves the previous version or the new one, whole. If power fails between the new file and deleting the old one, both stay and the newest is used. Some disk space can be left allocated after a power cut.

An older version is not installed over a newer one: remove it first. A file with the same name that is not the application's is never overwritten.

## Users

Applications run as whoever is logged in, with their [file permissions](CONSOLE.md#permissions). `/N/nano/apps` belongs to `root`, so only an administrator installs and removes them. The data folder is created for the user who installs; other users do not get one yet.

## Catalog

`cargo xtask app index` writes `build\catalog\`, a local test catalog with the layout `nanoos-packages` will have:

```
nano-index=1
sequence=1

id=nano.calculator
version=1.0.0
arch=x86_64 arm64 riscv64
abi=3
runtime=native
requires=console
file=packages/nano.calculator_1.0.0.nano
size=45508
sha256=…
```

It is a static text file: one block per version. `nano update`, `search`, `install <id>` and `upgrade` do not exist yet; they will download the package and use the same local installer.

### Trust (designed, not implemented)

The digests in packages and index only detect damage. Before any remote install:

1. A **root key** (Ed25519) is built into the kernel. Its private half stays offline.
2. `keys` in the catalog lists the publisher keys and their validity, signed by the root key.
3. `index.sig` signs the whole index with one of those keys. Without a valid signature the index is ignored.
4. `sequence` only grows: an index older than the last accepted one is rejected.
5. A downloaded package must match the size and digest of the signed index.
6. A key is revoked by publishing a new `keys` list; changing the root key needs a new system version.

None of this catalog design exists yet. What does exist: on x86-64, an application is only installed and run if it is [signed](SECURITY.md). On ARM64 and RISC-V, installing a local file trusts whoever copied it.

## Not yet

- Remote catalog and dependencies between applications; signatures on ARM64 and RISC-V.
- Applications read, write and delete files, but cannot read the resources of their package.
