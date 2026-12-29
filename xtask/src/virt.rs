//! ARM64 y RISC-V en las máquinas `virt`: la misma batería básica en ambas.

use crate::gui_tests::{Monitor, drive};
use crate::net_tests::{check_site, free_port, net_args};
use crate::{QEMU_FAILURE, QEMU_SUCCESS, cargo, cargo_env, expect, pe, qemu, repo, root};
use nano_kernel::module::Arch;
use nano_kernel::{elf, fat};
use std::env;
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};

pub struct Machine {
    pub name: &'static str,
    target: &'static str,
    qemu: &'static str,
    args: &'static [&'static str],
}

pub const MACHINES: [Machine; 2] = [
    Machine {
        name: "arm64",
        target: "aarch64-unknown-none-softfloat",
        qemu: "qemu-system-aarch64",
        args: &[
            "-machine",
            "virt",
            "-cpu",
            "cortex-a57",
            "-semihosting-config",
            "enable=on,target=native",
        ],
    },
    Machine {
        name: "riscv64",
        target: "riscv64imac-unknown-none-elf",
        qemu: "qemu-system-riscv64",
        args: &["-machine", "virt", "-bios", "default"],
    },
];

/// Emulado sin aceleración y con varias descargas cifradas: más margen.
const SLOW: std::time::Duration = std::time::Duration::from_secs(360);

fn build(machine: &Machine, feature: Option<&str>) -> Result<PathBuf, String> {
    let mut args = vec![
        "build",
        "--package",
        "nano-virt",
        "--release",
        "--target",
        machine.target,
    ];
    if let Some(feature) = feature {
        args.extend(["--features", feature]);
    }
    cargo(&args)?;
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    Ok(target.join(machine.target).join("release/nano-virt"))
}

/// El disco de arranque UEFI: un volumen FAT con el kernel dentro de su
/// cargador.
fn uefi_disk(machine: &Machine, files: &[fat::File]) -> Result<PathBuf, String> {
    let kernel = fs::read(build(machine, None)?).map_err(|e| e.to_string())?;
    let (elf_machine, pe_machine, name, long) = match machine.name {
        "arm64" => (elf::AARCH64, 0xAA64, b"BOOTAA64EFI", None),
        _ => (elf::RISCV, 0x5064, b"BOOTRI~1EFI", Some("BOOTRISCV64.EFI")),
    };
    let (_, flat) = elf::flatten(&kernel, elf_machine).ok_or("kernel ELF no válido")?;
    let path = root().join(format!("build/kernel-{}.bin", machine.name));
    fs::write(&path, flat).map_err(|e| e.to_string())?;
    cargo_env(
        &[
            "rustc",
            "--package",
            "nano-efi",
            "--release",
            "--target",
            machine.target,
            "--",
            "-Crelocation-model=pie",
        ],
        &[("NANO_KERNEL", path.as_os_str())],
    )?;
    let directory = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target"));
    let loader = directory.join(machine.target).join("release/nano-efi");
    let loader = fs::read(&loader).map_err(|e| format!("{}: {e}", loader.display()))?;
    let efi = pe::efi(&loader, elf_machine, pe_machine)?;
    let size = fat::volume_bytes(&efi, files).ok_or("el cargador no cabe en FAT12")?;
    let mut volume = vec![0; size];
    fat::write_volume_as(&mut volume, name, long, &efi, files)
        .ok_or("no se pudo crear el volumen")?;
    let disk = root().join(format!("build/uefi-{}.img", machine.name));
    fs::write(&disk, volume).map_err(|e| e.to_string())?;
    Ok(disk)
}

/// El disco de instalación de `machine`: arranca por UEFI e instala en el primer
/// disco vacío usando el repositorio de `repository` (dirección:puerto).
fn setup_disk(machine: &Machine, repository: &str) -> Result<PathBuf, String> {
    offline_disk(machine, repository, None)
}

/// El medio de instalación; con `profile`, lleva lo necesario para no descargar.
fn offline_disk(
    machine: &Machine,
    repository: &str,
    profile: Option<&str>,
) -> Result<PathBuf, String> {
    let address = format!("{repository}\n");
    let carried = match profile {
        Some(profile) => {
            let (arch, suffix) = match machine.name {
                "arm64" => (Arch::Aarch64, "aarch64"),
                _ => (Arch::Riscv64, "riscv64"),
            };
            Some(repo::carried(profile, arch, suffix)?)
        }
        None => None,
    };
    let mut files: Vec<fat::File> =
        vec![(b"REPO       ", address.as_bytes()), (b"INSTALL    ", b"1")];
    if let Some((catalog, packages)) = &carried {
        files.push((b"CATALOG    ", catalog));
        files.push((b"PACKAGES   ", packages));
    }
    let disk = uefi_disk(machine, &files)?;
    let name = profile.map_or_else(
        || format!("nano-setup-{}.img", machine.name),
        |p| format!("nanoos-{p}-offline-{}.img", machine.name),
    );
    let out = root().join("build").join(name);
    fs::copy(&disk, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// El disco en vivo de `name`: entra en la consola con el escritorio cargado.
pub fn live(name: &str) -> Result<PathBuf, String> {
    let machine = find(name)?;
    let (arch, suffix) = match machine.name {
        "arm64" => (Arch::Aarch64, "aarch64"),
        _ => (Arch::Riscv64, "riscv64"),
    };
    let (catalog, packages) = repo::carried("desktop", arch, suffix)?;
    let files: Vec<fat::File> = vec![
        (b"SESSION    ", b"1\n"),
        (b"PROFILES   ", b"desktop"),
        (b"CATALOG    ", &catalog),
        (b"PACKAGES   ", &packages),
    ];
    let out = root().join(format!("build/nanoos-live-{}.img", machine.name));
    fs::copy(uefi_disk(machine, &files)?, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// El medio de `name` para `cargo xtask iso`.
pub fn medium(name: &str, repository: &str, profile: Option<&str>) -> Result<PathBuf, String> {
    offline_disk(find(name)?, repository, profile)
}
/// `cargo xtask virt <arm64|riscv64> media a.b.c.d:puerto`.
pub fn media(name: &str, repository: &str) -> Result<(), String> {
    let machine = find(name)?;
    // El kernel solo entiende una dirección IPv4 con su puerto.
    repository
        .parse::<SocketAddrV4>()
        .map_err(|_| "uso: cargo xtask virt <arm64|riscv64> media a.b.c.d:puerto")?;
    println!("{}", setup_disk(machine, repository)?.display());
    Ok(())
}

/// QEMU con su firmware UEFI, arrancando de `disk`.
fn uefi_run(
    machine: &Machine,
    disk: &Path,
    extra: &[&str],
    steps: &[(&str, &str)],
) -> Result<qemu::Run, String> {
    let drive = format!("file={},format=raw,if=none,id=boot", disk.display());
    let mut args = machine.args.to_vec();
    // Sin ACPI, el firmware publica el árbol de dispositivos.
    let board = format!("{},acpi=off", machine.args[1]);
    args[1] = &board;
    args.extend(["-drive", &drive]);
    args.extend(["-device", "virtio-blk-pci,drive=boot,bootindex=0"]);
    args.extend(extra);
    let code = match machine.name {
        "arm64" => ["edk2-aarch64-code.fd", "edk2-arm-vars.fd"],
        _ => ["edk2-riscv-code.fd", "edk2-riscv-vars.fd"],
    };
    qemu::firmware(machine.qemu, &args, code, steps, SLOW)
}

/// Instala el perfil de escritorio en un disco vacío, arranca de él y lo maneja
/// con el teclado y la tableta virtio: las capturas han de ser las del modelo.
fn uefi_desktop(
    machine: &Machine,
    source: &Path,
    disks: &[&str],
    target: &Path,
    network: &[&str],
) -> Result<(), String> {
    fs::write(target, vec![0; 16 << 20]).map_err(|e| e.to_string())?;
    let steps = [
        ("What to install", "desktop"),
        ("Target disk", "2"),
        ("Type YES to continue:", "YES"),
    ];
    let run = uefi_run(machine, source, disks, &steps)?;
    expect(&run, QEMU_SUCCESS, &["NANO install=ok disk=2"])
        .map_err(|e| format!("{} instalar: {e}", machine.name))?;

    let (monitor, qmp) = (free_port()?, free_port()?);
    let consoles = [monitor, qmp].map(|p| format!("tcp:127.0.0.1:{p},server,nowait"));
    let extra = [
        "-monitor",
        &consoles[0],
        "-qmp",
        &consoles[1],
        "-device",
        "virtio-gpu-pci",
        "-device",
        "virtio-keyboard-pci",
        "-device",
        "virtio-tablet-pci",
    ];
    uefi_serve(
        machine,
        target,
        "virtio-net-pci",
        &extra,
        "desktop ready",
        &["desktop closed", "NANO shell=ready", "NANO READY"],
        |_| drive(monitor, Some(qmp)),
    )
    .map_err(|e| format!("{} escritorio: {e}", machine.name))?;

    let run = uefi_run(machine, target, network, &[("nano> ", "exit")])?;
    expect(&run, QEMU_SUCCESS, &["no screen", "NANO shell=ready"])
        .map_err(|e| format!("{} sin pantalla: {e}", machine.name))?;
    Ok(())
}

/// Arranca de `disk` con red y los dispositivos `extra`; cuando aparece
/// `ready`, `client` actúa desde fuera. Devuelve la consola.
fn uefi_serve(
    machine: &Machine,
    disk: &Path,
    card: &str,
    extra: &[&str],
    ready: &str,
    wanted: &[&str],
    client: impl FnOnce(u16) -> Result<(), String>,
) -> Result<String, String> {
    let drive = format!("file={},format=raw,if=none,id=boot", disk.display());
    let port = free_port()?;
    let network = net_args(port).map(|a| a.replace("virtio-net-pci", card));
    let mut args = machine.args.to_vec();
    let board = format!("{},acpi=off", machine.args[1]);
    args[1] = &board;
    args.extend(["-drive", &drive]);
    args.extend(["-device", "virtio-blk-pci,drive=boot,bootindex=0"]);
    args.extend(["-device", "virtio-rng-pci"]);
    args.extend(network.iter().map(String::as_str));
    args.extend(extra);
    // Con `restrict` no se llega al repositorio del anfitrión.
    let open: Vec<String> = args.iter().map(|a| a.replace("restrict=on,", "")).collect();
    let args: Vec<&str> = open.iter().map(String::as_str).collect();
    let code = match machine.name {
        "arm64" => ["edk2-aarch64-code.fd", "edk2-arm-vars.fd"],
        _ => ["edk2-riscv-code.fd", "edk2-riscv-vars.fd"],
    };
    qemu::firmware_serve(machine.qemu, &args, code, ready, wanted, SLOW, || {
        client(port)
    })
}

/// Desde un disco de arranque con la marca de instalar, escribe otro vacío y
/// no toca uno con datos; después arranca solo de lo instalado.
fn installs(machine: &Machine) -> Result<(), String> {
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    let source = setup_disk(machine, &format!("10.0.2.2:{port}"))?;
    let target = root().join(format!("build/installed-{}.img", machine.name));
    fs::write(&target, vec![0; 16 << 20]).map_err(|e| e.to_string())?;
    let drive = format!("file={},format=raw,if=none,id=d0", target.display());
    let network = [
        "-netdev",
        "user,id=n0",
        "-device",
        "virtio-net-pci,netdev=n0",
        // Sin aleatoriedad no hay TLS.
        "-device",
        "virtio-rng-pci",
    ];
    let used = root().join(format!("build/used-{}.img", machine.name));
    let mut data = vec![0; 16 << 20];
    data[..9].copy_from_slice(b"NANO-READ");
    fs::write(&used, &data).map_err(|e| e.to_string())?;
    let kept = format!("file={},format=raw,if=none,id=d1", used.display());
    // El disco con datos va antes que el vacío.
    let disks = [
        "-drive",
        &kept,
        "-device",
        "virtio-blk-pci,drive=d1",
        "-drive",
        &drive,
        "-device",
        "virtio-blk-pci,drive=d0",
    ];
    let blank = [&disks[..], &network].concat();
    const WHAT: &str = "What to install";
    const DISK: &str = "Target disk";
    const CONFIRM: &str = "Type YES to continue:";
    let empty = vec![0; 16 << 20];
    // Elegir el disco con datos o no confirmar no escribe en ninguno.
    for steps in [
        // Un disco con datos solo se borra escribiendo ERASE: un SI no basta.
        &[
            (WHAT, "server"),
            (DISK, "1"),
            ("Type ERASE to continue:", "YES"),
        ][..],
        &[(WHAT, "server"), (DISK, "2"), (CONFIRM, "no")],
    ] {
        let run = uefi_run(machine, &source, &blank, steps)?;
        expect(
            &run,
            QEMU_SUCCESS,
            &["Nothing has been written.", "NANO READY"],
        )
        .map_err(|e| format!("{} negarse: {e}", machine.name))?;
        if fs::read(&target).map_err(|e| e.to_string())? != empty {
            return Err(format!("{}: se escribió sin confirmar", machine.name));
        }
    }
    if fs::read(&used).map_err(|e| e.to_string())? != data {
        return Err(format!("{}: se borró sin escribir ERASE", machine.name));
    }
    println!("ok {}::writes-nothing-without-confirmation", machine.name);

    // Lo que aún no existe para esta máquina no se ofrece a medias.
    let run = uefi_run(machine, &source, &blank, &[(WHAT, "ai")])?;
    expect(
        &run,
        QEMU_SUCCESS,
        &["NANO install=failed profile not available"],
    )
    .map_err(|e| format!("{} perfil: {e}", machine.name))?;

    let steps = [(WHAT, "server"), (DISK, "2"), (CONFIRM, "YES")];
    let run = uefi_run(machine, &source, &blank, &steps)?;
    for wanted in [
        "NANO install.skipped disk=1 NotEmpty",
        "NANO install=ok disk=2",
    ] {
        expect(&run, QEMU_SUCCESS, &[wanted, "NANO READY"])
            .map_err(|e| format!("{} instalar: {e}", machine.name))?;
    }
    if fs::read(&used).map_err(|e| e.to_string())? != data {
        return Err(format!("{}: se escribió un disco con datos", machine.name));
    }
    println!("ok {}::installs-to-empty-disk", machine.name);

    let typed = [
        ("nano> ", "services"),
        ("nano> ", "memory"),
        ("nano> ", "exit"),
    ];
    let run = uefi_run(machine, &target, &network, &typed)?;
    expect(
        &run,
        QEMU_SUCCESS,
        &[
            "NANO module.virtio-blk=active devices=1 source=repository",
            "NANO shell=ready",
            "  2 httpd",
            "NANO mem.free_kib=",
            "NANO READY",
        ],
    )
    .map_err(|e| format!("{} instalado: {e}", machine.name))?;
    if run.serial.contains("NANO install") {
        return Err(format!("{}: lo instalado vuelve a instalar", machine.name));
    }
    println!("ok {}::boots-from-installed-disk", machine.name);

    uefi_serve(
        machine,
        &target,
        "virtio-net-pci",
        &[],
        "NANO net.listening",
        &["logger http 200", "logger http 404"],
        check_site,
    )
    .map_err(|e| format!("{} server: {e}", machine.name))?;
    println!("ok {}::serves-http", machine.name);

    // Sobre lo instalado: se añade el escritorio y se quita el servidor.
    for (command, services) in [("add desktop", "httpd"), ("remove server", "desktop")] {
        let steps = [(WHAT, command), (CONFIRM, "YES")];
        let run = uefi_run(machine, &source, &blank, &steps)?;
        expect(&run, QEMU_SUCCESS, &["NANO change=ok", "NANO READY"])
            .map_err(|e| format!("{} {command}: {e}", machine.name))?;
        let run = uefi_run(machine, &target, &network, &[("nano> ", "exit")])?;
        expect(&run, QEMU_SUCCESS, &[services, "NANO shell=ready"])
            .map_err(|e| format!("{} tras {command}: {e}", machine.name))?;
    }
    println!("ok {}::adds-and-removes-a-profile", machine.name);
    crate::app_tests::run(machine.name, |apps, typed| {
        let drive = format!("file={},format=raw,if=none,id=a0", apps.display());
        let extra = [
            &network[..],
            &["-drive", &drive, "-device", "virtio-blk-pci,drive=a0"],
        ]
        .concat();
        uefi_run(machine, &target, &extra, typed)
    })?;
    // Medio sin conexión: instala y arranca sin tarjeta de red.
    let offline = offline_disk(machine, "10.0.2.2:1", Some("server"))?;
    let steps = [(WHAT, "server"), (DISK, "2"), (CONFIRM, "YES")];
    fs::write(&target, &empty).map_err(|e| e.to_string())?;
    let run = uefi_run(machine, &offline, &disks, &steps)?;
    expect(&run, QEMU_SUCCESS, &["source=medium", "NANO install=ok"])
        .map_err(|e| format!("{} instalar sin red: {e}", machine.name))?;
    let typed = [("nano> ", "services"), ("nano> ", "exit")];
    let run = uefi_run(machine, &target, &[], &typed)?;
    expect(
        &run,
        QEMU_SUCCESS,
        &["name=httpd no network", "  1 logger", "NANO READY"],
    )
    .map_err(|e| format!("{} arrancar sin red: {e}", machine.name))?;
    println!("ok {}::installs-offline", machine.name);

    uefi_desktop(machine, &source, &blank, &target, &network)?;
    println!("ok {}::desktop-keyboard-and-pointer", machine.name);
    Ok(())
}

/// Un medio en vivo que lleva sus paquetes: entra en la consola sin instalar.
fn session_disk(machine: &Machine) -> Result<PathBuf, String> {
    let (arch, suffix) = match machine.name {
        "arm64" => (Arch::Aarch64, "aarch64"),
        _ => (Arch::Riscv64, "riscv64"),
    };
    let (catalog, packages) = repo::carried("server", arch, suffix)?;
    let files: Vec<fat::File> = vec![
        (b"SESSION    ", b"1\n"),
        (b"PROFILES   ", b"server"),
        (b"CATALOG    ", &catalog),
        (b"PACKAGES   ", &packages),
    ];
    let out = root().join(format!("build/session-{}.img", machine.name));
    fs::copy(uefi_disk(machine, &files)?, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
}

/// Se escribe una orden en un teclado USB, por el xHCI.
fn usb_keyboard(machine: &Machine) -> Result<(), String> {
    let disk = session_disk(machine)?;
    let monitor = free_port()?;
    let console = format!("tcp:127.0.0.1:{monitor},server,nowait");
    let extra = [
        "-monitor",
        &console,
        "-device",
        "qemu-xhci",
        "-device",
        "usb-kbd",
    ];
    uefi_serve(
        machine,
        &disk,
        "virtio-net-pci",
        &extra,
        "NANO shell=ready",
        &["NANO usb.hid=keyboard", "NANO mem.free_kib="],
        |_| {
            let mut monitor = Monitor::connect(monitor)?;
            // El indicador no acaba en salto de línea: se le da tiempo.
            std::thread::sleep(std::time::Duration::from_secs(5));
            for key in ["m", "e", "m", "o", "r", "y", "ret"] {
                monitor.command(&format!("sendkey {key}"))?;
            }
            Ok(())
        },
    )
    .map_err(|e| format!("{} teclado USB: {e}", machine.name))?;
    println!("ok {}::usb-keyboard", machine.name);
    Ok(())
}

/// Sin `virtio-net`, la red la pone el controlador Intel que va en el medio, y
/// por ella se sirve la web.
fn loaded_network_card(machine: &Machine) -> Result<(), String> {
    let disk = session_disk(machine)?;
    // De Intel, una de colas clásicas y otra de colas avanzadas.
    for (card, module) in [
        ("e1000", "intel-net-virt"),
        ("igb", "intel-net-virt"),
        ("rtl8139", "realtek-net-virt"),
        ("vmxnet3", "vmxnet3-virt"),
    ] {
        let active = format!("NANO module.{module}=active devices=1 source=medium");
        uefi_serve(
            machine,
            &disk,
            card,
            &[],
            "NANO net.listening",
            &[
                &active,
                "NANO net.ip=10.0.2.15 source=dhcp",
                "logger http 200",
                "logger http 404",
            ],
            check_site,
        )
        .map_err(|e| format!("{} {card}: {e}", machine.name))?;
        println!("ok {}::loaded-network-{card}", machine.name);
    }
    Ok(())
}

/// La interrupción del dispositivo `edu` llega a su controlador cargado, que
/// después se retira.
fn interrupts(machine: &Machine) -> Result<(), String> {
    let disk = session_disk(machine)?;
    let typed = [("nano> ", "rmmod edu"), ("nano> ", "exit")];
    let run = uefi_run(machine, &disk, &["-device", "edu"], &typed)?;
    for wanted in [
        "NANO module.edu=active",
        "NANO irq=ok",
        "NANO module.edu=removed",
    ] {
        expect(&run, QEMU_SUCCESS, &[wanted])
            .map_err(|e| format!("{} interrupción: {e}", machine.name))?;
    }
    println!("ok {}::interrupt-and-rmmod", machine.name);
    Ok(())
}

/// Arranca con un disco de cada clase que avisa por interrupción y comprueba
/// que su controlador las recibe.
fn disk_interrupts(machine: &Machine) -> Result<(), String> {
    let source = session_disk(machine)?;
    let data = root().join(format!("build/irq-disk-{}.img", machine.name));
    // El disco de arranque también es virtio-blk y avisa: por eso dos.
    for (name, device, wanted, times) in [
        ("nvme", "nvme,drive=d0,serial=nano", "device=1b36:0010", 1),
        ("ahci", "ahci,id=a", "device=8086:2922", 1),
        ("virtio-blk", "virtio-blk-pci,drive=d0", "device=1af4:10", 2),
    ] {
        fs::write(&data, vec![0; 16 << 20]).map_err(|e| e.to_string())?;
        let drive = format!("file={},format=raw,if=none,id=d0", data.display());
        let mut extra = vec!["-drive", drive.as_str(), "-device", device];
        if name == "ahci" {
            extra.extend(["-device", "ide-hd,drive=d0,bus=a.0"]);
        }
        let typed = [("nano> ", "df"), ("nano> ", "exit")];
        let run = uefi_run(machine, &source, &extra, &typed)?;
        let got = run
            .serial
            .lines()
            .filter(|line| line.contains("NANO irq=ok") && line.contains(wanted))
            .count();
        if got < times {
            return Err(format!("{} {name}: sin interrupción", machine.name));
        }
        println!("ok {}::{name}-interrupts", machine.name);
    }
    Ok(())
}
/// Solo las interrupciones, en las dos máquinas.
pub fn irqs() -> Result<(), String> {
    MACHINES.iter().try_for_each(|machine| {
        interrupts(machine)?;
        disk_interrupts(machine)
    })?;
    aia()
}

/// Solo los controladores de disco, en las dos máquinas.
pub fn disks() -> Result<(), String> {
    MACHINES.iter().try_for_each(other_disks)
}

/// RISC-V con AIA: los discos avisan por mensaje al IMSIC.
fn aia() -> Result<(), String> {
    let mut args = MACHINES[1].args.to_vec();
    args[1] = "virt,aia=aplic-imsic";
    let machine = Machine {
        name: "riscv64-aia",
        args: args.leak(),
        ..MACHINES[1]
    };
    interrupts(&machine)?;
    disk_interrupts(&machine)
}

/// Solo las tarjetas cargadas, en las dos máquinas.
pub fn nics() -> Result<(), String> {
    MACHINES.iter().try_for_each(loaded_network_card)
}

/// Solo las órdenes de la consola, sobre un sistema recién instalado.
pub fn console(name: &str) -> Result<(), String> {
    let machine = find(name)?;
    usb_keyboard(machine)?;
    loaded_network_card(machine)?;
    interrupts(machine)?;
    disk_interrupts(machine)?;
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    let source = setup_disk(machine, &format!("10.0.2.2:{port}"))?;
    let target = root().join(format!("build/console-installed-{name}.img"));
    fs::write(&target, vec![0; 16 << 20]).map_err(|e| e.to_string())?;
    let drive = format!("file={},format=raw,if=none,id=d0", target.display());
    let network = [
        "-netdev",
        "user,id=n0",
        "-device",
        "virtio-net-pci,netdev=n0",
        "-device",
        "virtio-rng-pci",
    ];
    let disks = ["-drive", &drive, "-device", "virtio-blk-pci,drive=d0"];
    let blank = [&disks[..], &network].concat();
    let steps = [
        ("What to install", "server"),
        ("Target disk", "1"),
        ("Type YES to continue:", "YES"),
    ];
    let run = uefi_run(machine, &source, &blank, &steps)?;
    expect(&run, QEMU_SUCCESS, &["NANO install=ok", "NANO READY"])
        .map_err(|e| format!("{name} instalar: {e}"))?;
    crate::app_tests::console(name, |apps, typed| {
        let drive = format!("file={},format=raw,if=none,id=a0", apps.display());
        let extra = [
            &network[..],
            &["-drive", &drive, "-device", "virtio-blk-pci,drive=a0"],
        ]
        .concat();
        uefi_run(machine, &target, &extra, typed)
    })?;

    // En un disco con sitio, lo instalado guarda archivos sin otro disco.
    let big = root().join(format!("build/console-data-{name}.img"));
    // Relleno de antemano: si no, Windows lo rellena al escribir al final, y el
    // controlador de disco se cansa de esperar.
    std::fs::File::create(&big)
        .and_then(|mut f| {
            std::io::copy(
                &mut std::io::Read::take(std::io::repeat(0), 512 << 20),
                &mut f,
            )
        })
        .map_err(|e| e.to_string())?;
    let drive = format!("file={},format=raw,if=none,id=d0", big.display());
    let installed = ["-drive", &drive, "-device", "virtio-blk-pci,drive=d0"];
    let blank = [&installed[..], &network].concat();
    let mut steps = steps.to_vec();
    // Cada arquitectura prueba un formato: NTFS en ARM64 y ext4 en RISC-V.
    let format = if name == "arm64" { "3" } else { "4" };
    steps.insert(2, ("Data partition format", format));
    let run = uefi_run(machine, &source, &blank, &steps)?;
    expect(&run, QEMU_SUCCESS, &["NANO install=ok"]).map_err(|e| format!("{name} datos: {e}"))?;
    let wanted = [
        ("mkdir /0/docs", "nano> "),
        ("echo kept > /0/docs/note", "nano> "),
        ("cat /0/docs/note", "\nkept"),
    ];
    for (order, wanted) in wanted {
        let typed = [("nano> ", order), ("nano> ", "exit")];
        let run = uefi_run(machine, &big, &network, &typed)?;
        expect(&run, QEMU_SUCCESS, &[wanted]).map_err(|e| format!("{name} {order}: {e}"))?;
    }
    println!("ok {name}::keeps-files-on-the-installed-disk");
    Ok(())
}

/// Arranca desde el firmware UEFI de QEMU, sin `-kernel`.
fn boots_from_uefi(machine: &Machine) -> Result<(), String> {
    let disk = uefi_disk(machine, &[])?;
    let run = uefi_run(machine, &disk, &[], &[])?;
    expect(
        &run,
        QEMU_SUCCESS,
        &["NANO efi", "NANO paging=ok", "NANO READY"],
    )
    .map_err(|e| format!("{} uefi: {e}", machine.name))?;
    println!("ok {}::boots-from-uefi", machine.name);
    // Las placas ARM64 suelen entregar el control en EL2.
    if machine.name == "arm64" {
        let run = uefi_run(machine, &disk, &["-machine", "virtualization=on"], &[])?;
        expect(
            &run,
            QEMU_SUCCESS,
            &["NANO efi level=2", "NANO timer=ok", "NANO READY"],
        )
        .map_err(|e| format!("{} uefi en EL2: {e}", machine.name))?;
        println!("ok {}::boots-from-uefi-at-el2", machine.name);
    }
    Ok(())
}
fn boot(machine: &Machine, feature: Option<&str>) -> Result<qemu::Run, String> {
    let kernel = build(machine, feature)?;
    qemu::kernel(machine.qemu, machine.args, &kernel, SLOW)
}

fn find(name: &str) -> Result<&'static Machine, String> {
    MACHINES
        .iter()
        .find(|m| m.name == name)
        .ok_or_else(|| "uso: cargo xtask virt <arm64|riscv64>".into())
}

/// Arranca y muestra la consola.
pub fn run(name: &str) -> Result<(), String> {
    let machine = find(name)?;
    let run = boot(machine, None)?;
    print!("{}", run.serial);
    expect(&run, QEMU_SUCCESS, &["NANO READY"])
}

/// Con un repositorio: descarga el controlador del disco, lee y escribe. Un
/// paquete alterado no se carga.
fn disk(machine: &Machine) -> Result<(), String> {
    let directory = repo::generate()?;
    let log = repo::Log::default();
    let port = repo::serve(directory.clone(), Ipv4Addr::LOCALHOST, 0, log.clone())?;
    let path = root().join(format!("build/virt-{}.img", machine.name));
    let mut image = vec![0; 1 << 20];
    image[..9].copy_from_slice(b"NANO-READ");
    fs::write(&path, &image).map_err(|e| e.to_string())?;
    let drive = format!("file={},format=raw,if=none,id=d0", path.display());
    let repository = format!("nano.repo=10.0.2.2:{port}");
    let mut args = machine.args.to_vec();
    args.extend(["-drive", &drive, "-device", "virtio-blk-pci,drive=d0"]);
    args.extend(["-device", "virtio-rng-pci"]);
    args.extend(["-netdev", "user,id=n0"]);
    args.extend(["-device", "virtio-net-pci,netdev=n0"]);
    args.extend(["-append", &repository]);
    let kernel = build(machine, Some("selftest-disk-write"))?;
    let run = qemu::kernel(machine.qemu, &args, &kernel, SLOW)?;
    for wanted in [
        "NANO module.virtio-rng=active",
        "NANO net.ip=10.0.2.15 source=dhcp",
        "NANO module.virtio-blk=active devices=1 source=repository",
        "NANO disk sectors=2048 first=\"NANO-READ\"",
        "NANO disk.write=ok",
    ] {
        expect(&run, QEMU_SUCCESS, &[wanted, "NANO READY"])
            .map_err(|e| format!("{} disco: {e}", machine.name))?;
    }
    let written = fs::read(&path).map_err(|e| e.to_string())?;
    if written[512..522] != *b"NANO-WRITE" {
        return Err(format!("{}: la escritura no llegó al disco", machine.name));
    }
    let suffix = if machine.name == "arm64" {
        "aarch64"
    } else {
        "riscv64"
    };
    let name = format!("virtio-blk.{suffix}.npk");
    let asked = log.lock().map_err(|e| e.to_string())?.clone();
    if asked != ["/catalog".to_string(), format!("/{name}")] {
        return Err(format!("descargas inesperadas: {asked:?}"));
    }
    println!("ok {}::driver-from-repository", machine.name);

    let package = directory.join(&name);
    let mut bad = fs::read(&package).map_err(|e| e.to_string())?;
    let middle = bad.len() / 2;
    bad[middle] ^= 1;
    fs::write(&package, bad).map_err(|e| e.to_string())?;
    fs::write(&path, &image).map_err(|e| e.to_string())?;
    let run = qemu::kernel(machine.qemu, &args, &kernel, SLOW)?;
    let rejected = "NANO module.virtio-blk=failed paquete rechazado";
    expect(&run, QEMU_SUCCESS, &[rejected, "NANO READY"])
        .map_err(|e| format!("{} alterado: {e}", machine.name))?;
    if run.serial.contains("NANO disk sectors") {
        return Err(format!("{}: se usó un paquete alterado", machine.name));
    }
    println!("ok {}::rejects-altered-driver", machine.name);
    Ok(())
}

/// Los demás controladores de disco del repositorio, cada uno con su hardware.
fn other_disks(machine: &Machine) -> Result<(), String> {
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    let repository = format!("nano.repo=10.0.2.2:{port}");
    for (name, module, devices, confined) in [
        ("sata", "ahci", "ahci,id=sata ide-hd,drive=d0,bus=sata.0"),
        ("nvme", "nvme", "nvme,drive=d0,serial=nano"),
        (
            "virtio-scsi",
            "virtio-scsi",
            "virtio-scsi-pci,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        ("pvscsi", "pvscsi", "pvscsi,id=s scsi-hd,drive=d0,bus=s.0"),
        (
            "megaraid",
            "megaraid",
            "megasas,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        (
            "mptsas",
            "mptsas",
            "mptsas1068,id=s scsi-hd,drive=d0,bus=s.0",
        ),
        ("sd", "sdhci", "sdhci-pci sd-card,drive=d0"),
        ("emmc", "sdhci", "sdhci-pci emmc,drive=d0"),
    ]
    .into_iter()
    .flat_map(|disk| [(disk, false), (disk, true)])
    .map(|((name, module, devices), confined)| (name, module, devices, confined))
    {
        let path = root().join(format!("build/virt-{}-{name}.img", machine.name));
        let mut image = vec![0; 16 << 20];
        image[..9].copy_from_slice(b"NANO-READ");
        fs::write(&path, image).map_err(|e| e.to_string())?;
        let drive = format!("file={},format=raw,if=none,id=d0", path.display());
        let mut args = machine.args.to_vec();
        let (option, unit) = if machine.name == "arm64" {
            ("iommu=smmuv3", "NANO iommu=smmuv3")
        } else {
            ("iommu-sys=on", "NANO iommu=riscv")
        };
        let board = format!("{},{option}", args[1]);
        if confined {
            args[1] = &board;
        }
        args.extend(["-drive", &drive]);
        for device in devices.split_whitespace() {
            args.extend(["-device", device]);
        }
        args.extend(["-netdev", "user,id=n0"]);
        args.extend(["-device", "virtio-net-pci,netdev=n0"]);
        args.extend(["-device", "virtio-rng-pci"]);
        args.extend(["-append", &repository]);
        let kernel = build(machine, Some("selftest-disk-write"))?;
        let run = qemu::kernel(machine.qemu, &args, &kernel, SLOW)?;
        let loaded = format!("NANO module.{module}=active devices=1 source=repository");
        for wanted in [
            loaded.as_str(),
            "NANO disk sectors=32768 first=\"NANO-READ\"",
            "NANO disk.write=ok",
        ] {
            expect(&run, QEMU_SUCCESS, &[wanted, "NANO READY"])
                .map_err(|e| format!("{} {name}: {e}", machine.name))?;
        }
        if confined && (!run.serial.contains(unit) || run.serial.contains("iommu.fault")) {
            return Err(format!(
                "{} {name}: la IOMMU no está bien:\n{}",
                machine.name, run.serial
            ));
        }
        let written = fs::read(&path).map_err(|e| e.to_string())?;
        if written[512..522] != *b"NANO-WRITE" {
            return Err(format!("{} {name}: la escritura no llegó", machine.name));
        }
        println!(
            "ok {}::disk-{name}{}",
            machine.name,
            if confined { "-iommu" } else { "" }
        );
    }
    Ok(())
}

pub fn test() -> Result<(), String> {
    let cases: [(Option<&str>, i32, &[&str]); 6] = [
        (
            None,
            QEMU_SUCCESS,
            &[
                "NANO boot",
                "NANO cpu.exceptions=ok",
                "NANO mem.usable_kib=",
                "NANO mem.frames=ok",
                "NANO heap=ok",
                "NANO paging=ok",
                "NANO timer=ok",
                "NANO READY",
            ],
        ),
        (
            Some("selftest-panic"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO PANIC", "selftest"],
        ),
        (
            Some("selftest-null"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Read address=0x0 "],
        ),
        (
            Some("selftest-write-code"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Write "],
        ),
        (
            Some("selftest-exec-data"),
            QEMU_FAILURE,
            &["NANO timer=ok", "NANO EXCEPTION fault=Execute "],
        ),
        (
            Some("selftest-overflow"),
            QEMU_FAILURE,
            &[
                "NANO timer=ok",
                "NANO stack.overflow",
                "NANO EXCEPTION fault=Write ",
            ],
        ),
    ];
    for machine in &MACHINES {
        for (feature, code, markers) in cases {
            let name = feature.unwrap_or("boot");
            let run = boot(machine, feature)?;
            expect(&run, code, markers).map_err(|e| format!("{} {name}: {e}", machine.name))?;
            println!("ok {}::{name}", machine.name);
        }
        boots_from_uefi(machine)?;
        installs(machine)?;
        console(machine.name)?;
        disk(machine)?;
        other_disks(machine)?;
    }
    Ok(())
}
