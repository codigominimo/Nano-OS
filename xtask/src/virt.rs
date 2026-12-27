//! ARM64 y RISC-V en las máquinas `virt`: la misma batería básica en ambas.

use crate::{QEMU_FAILURE, QEMU_SUCCESS, TIMEOUT, cargo, cargo_env, expect, pe, qemu, repo, root};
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
    let address = format!("{repository}\n");
    let disk = uefi_disk(
        machine,
        &[(b"REPO       ", address.as_bytes()), (b"INSTALL    ", b"1")],
    )?;
    let out = root().join(format!("build/nano-setup-{}.img", machine.name));
    fs::copy(&disk, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(out)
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
    args[1] = "virt,acpi=off";
    args.extend(["-drive", &drive]);
    args.extend(["-device", "virtio-blk-pci,drive=boot,bootindex=0"]);
    args.extend(extra);
    let code = match machine.name {
        "arm64" => ["edk2-aarch64-code.fd", "edk2-arm-vars.fd"],
        _ => ["edk2-riscv-code.fd", "edk2-riscv-vars.fd"],
    };
    qemu::firmware(machine.qemu, &args, code, steps, TIMEOUT)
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
    const DISK: &str = "Target disk";
    const CONFIRM: &str = "Type YES to continue:";
    let empty = vec![0; 16 << 20];
    // Elegir el disco con datos o no confirmar no escribe en ninguno.
    for steps in [&[(DISK, "1")][..], &[(DISK, "2"), (CONFIRM, "no")]] {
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
    println!("ok {}::writes-nothing-without-confirmation", machine.name);

    let run = uefi_run(machine, &source, &blank, &[(DISK, "2"), (CONFIRM, "YES")])?;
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

    let typed = [("nano> ", "memory"), ("nano> ", "exit")];
    let run = uefi_run(machine, &target, &network, &typed)?;
    expect(
        &run,
        QEMU_SUCCESS,
        &[
            "NANO module.virtio-blk=active devices=1 source=repository",
            "NANO shell=ready",
            "NANO mem.free_kib=",
            "NANO READY",
        ],
    )
    .map_err(|e| format!("{} instalado: {e}", machine.name))?;
    if run.serial.contains("NANO install") {
        return Err(format!("{}: lo instalado vuelve a instalar", machine.name));
    }
    println!("ok {}::boots-from-installed-disk", machine.name);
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
    qemu::kernel(machine.qemu, machine.args, &kernel, TIMEOUT)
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
    let run = qemu::kernel(machine.qemu, &args, &kernel, TIMEOUT)?;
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
    let run = qemu::kernel(machine.qemu, &args, &kernel, TIMEOUT)?;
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
    for (name, module, devices) in [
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
    ] {
        let path = root().join(format!("build/virt-{}-{name}.img", machine.name));
        let mut image = vec![0; 16 << 20];
        image[..9].copy_from_slice(b"NANO-READ");
        fs::write(&path, image).map_err(|e| e.to_string())?;
        let drive = format!("file={},format=raw,if=none,id=d0", path.display());
        let mut args = machine.args.to_vec();
        args.extend(["-drive", &drive]);
        for device in devices.split_whitespace() {
            args.extend(["-device", device]);
        }
        args.extend(["-netdev", "user,id=n0"]);
        args.extend(["-device", "virtio-net-pci,netdev=n0"]);
        args.extend(["-device", "virtio-rng-pci"]);
        args.extend(["-append", &repository]);
        let kernel = build(machine, Some("selftest-disk-write"))?;
        let run = qemu::kernel(machine.qemu, &args, &kernel, TIMEOUT)?;
        let loaded = format!("NANO module.{module}=active devices=1 source=repository");
        for wanted in [
            loaded.as_str(),
            "NANO disk sectors=32768 first=\"NANO-READ\"",
            "NANO disk.write=ok",
        ] {
            expect(&run, QEMU_SUCCESS, &[wanted, "NANO READY"])
                .map_err(|e| format!("{} {name}: {e}", machine.name))?;
        }
        let written = fs::read(&path).map_err(|e| e.to_string())?;
        if written[512..522] != *b"NANO-WRITE" {
            return Err(format!("{} {name}: la escritura no llegó", machine.name));
        }
        println!("ok {}::disk-{name}", machine.name);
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
        disk(machine)?;
        other_disks(machine)?;
    }
    Ok(())
}
