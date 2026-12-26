//! Ciclo completo: la ISO abre el instalador, instala desde el repositorio o
//! desde el propio medio, y el disco arranca sin conexión.

mod rollback;

use crate::install_tests::{blank_disk, disk_args, read};
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, compile, expect};
use crate::{net_tests, qemu, repo};
use nano_kernel::module::Version;
use std::fs;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

/// Dirección del anfitrión vista desde la red de usuario de QEMU.
const HOST: &str = "10.0.2.2";

/// ISO del instalador; con `packages`, no necesita red.
pub fn medium(
    name: &str,
    repository: String,
    packages: Option<Vec<u8>>,
) -> Result<PathBuf, String> {
    let media = Media {
        initrd: None,
        packages,
        install: None,
        remove: None,
        model: None,
        setup: Some(repository),
    };
    Ok(build_media(name, None, media)?.iso)
}

/// El repositorio que sirve el anfitrión en `port`.
pub fn host(port: u16) -> String {
    format!("{HOST}:{port}")
}

/// Red con salida al anfitrión, para llegar al repositorio.
pub const NETWORK: [&str; 4] = [
    "-netdev",
    "user,id=n0",
    "-device",
    "virtio-net-pci,netdev=n0",
];

fn converse(
    iso: &Path,
    disk: &Path,
    network: bool,
    steps: &[(&str, &str)],
    reboots: bool,
) -> Result<String, String> {
    let args = disk_args(disk, "");
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    if network {
        extra.extend(NETWORK);
    }
    let run = qemu::converse(iso, &extra, steps, reboots, TIMEOUT)?;
    // Al reiniciar, `-no-reboot` cierra QEMU con 0.
    if reboots && run.exit_code != Some(0) {
        return Err(format!("código {:?}:\n{}", run.exit_code, run.serial));
    }
    Ok(run.serial)
}

fn contains(serial: &str, wanted: &[&str]) -> Result<(), String> {
    match wanted.iter().find(|w| !serial.contains(*w)) {
        Some(missing) => Err(format!("falta `{missing}`:\n{serial}")),
        None => Ok(()),
    }
}

fn extra_of(disk: &Path) -> [String; 4] {
    disk_args(disk, "")
}

/// Elegir, confirmar y reiniciar.
fn answers(selection: &str) -> [(&'static str, &str); 4] {
    [
        ("Qué instalar", selection),
        ("Disco de destino", "0"),
        ("para continuar:", "SI"),
        ("pulsa Enter para reiniciar", ""),
    ]
}

pub fn run() -> Result<(), String> {
    let directory = repo::generate()?;
    let log = repo::Log::default();
    let port = repo::serve(directory.clone(), Ipv4Addr::LOCALHOST, 0, log.clone())?;
    let online = medium("nano-setup-test", host(port), None)?;

    // Se niega a seguir sin confirmación y no escribe nada.
    let disk = blank_disk("disk-setup.img")?;
    let mut refused = answers("server");
    refused[2].1 = "no";
    let serial = converse(&online, &disk, true, &refused[..3], false)?;
    contains(&serial, &["== Instalador de Nano OS ==", "Disco 0: 16 MiB"])?;
    if read(&disk)?.iter().any(|&b| b != 0) {
        return Err("se escribió sin confirmación".into());
    }
    println!("ok setup::opens-the-installer-and-asks-first");

    log.lock().map_err(|e| e.to_string())?.clear();
    let serial = converse(&online, &disk, true, &answers("server"), true)?;
    contains(
        &serial,
        &[
            "Red: ",
            "NANO net.ip=10.0.2.15 source=dhcp",
            "IP 10.0.2.15 (DHCP)",
            "controlador virtio-pci (incluido en la ISO)",
            "controlador virtio-blk (del repositorio)",
            "controlador virtio-net (incluido en la ISO)",
            "NANO install.package name=logger",
            "NANO install.package name=httpd",
            "NANO install=ok disk=0",
            "NANO reboot",
        ],
    )?;
    let asked = log.lock().map_err(|e| e.to_string())?.clone();
    if asked
        != [
            "/catalog",
            "/ahci.npk",
            "/virtio-blk.npk",
            "/logger.npk",
            "/httpd.npk",
        ]
    {
        return Err(format!("descargas inesperadas: {asked:?}"));
    }
    println!("ok setup::installs-from-the-repository");

    // Sin ISO, sin repositorio y sin salida a la red.
    let serial = net_tests::serve(&disk, &["logger http 200", "logger http 404"])?;
    contains(
        &serial,
        &["NANO package name=httpd version=0.1.0 signature=ok"],
    )?;
    let args = disk_args(&disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::headless(None, &extra, TIMEOUT)?;
    // El controlador descargado quedó en el disco.
    expect(
        &run,
        QEMU_SUCCESS,
        &[
            "NANO module.virtio-blk=active devices=1 source=package",
            "name=httpd sin red",
            "NANO READY",
        ],
    )?;
    println!("ok setup::boots-from-disk-offline");

    let update = [
        ("Qué instalar", "actualizar"),
        ("para continuar:", "SI"),
        ("Qué instalar", ""),
    ];
    let before = read(&disk)?;
    let serial = converse(&online, &disk, true, &update, false)?;
    contains(&serial, &["NANO update=unchanged disk=0"])?;
    if read(&disk)? != before {
        return Err("se reescribió un disco al día".into());
    }
    println!("ok setup::update-does-nothing-when-current");

    repo::publish_newer(&directory, "httpd", Version(0, 1, 1))?;
    let newer = [
        ("Qué instalar", "actualizar"),
        ("para continuar:", "SI"),
        ("pulsa Enter para reiniciar", ""),
    ];
    let serial = converse(&online, &disk, true, &newer, true)?;
    contains(&serial, &["NANO update=ok disk=0"])?;
    let serial = net_tests::serve(&disk, &["logger http 200"])?;
    contains(
        &serial,
        &[
            "NANO loader.trial",
            "NANO package name=httpd version=0.1.1 signature=ok",
            "NANO update.confirmed disk=0",
        ],
    )?;
    println!("ok setup::updates-an-installed-disk");
    rollback::run(&disk)?;

    // Un kernel del repositorio que falla: se prueba y se vuelve al anterior.
    let broken = compile(
        "nano-boot",
        &["--features", "selftest-early-panic"],
        "nano-boot",
    )?;
    repo::publish_kernel(&directory, Version(0, 1, 1), &broken)?;
    converse(&online, &disk, true, &newer, true)?;
    let run = qemu::headless(
        None,
        &extra_of(&disk)
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        TIMEOUT,
    )?;
    expect(&run, 0, &["NANO loader.trial", "NANO PANIC"])?;
    let serial = net_tests::serve(&disk, &["logger http 200"])?;
    if serial.contains("NANO PANIC") {
        return Err("se quedó el kernel que falla".into());
    }
    println!("ok setup::returns-from-a-bad-kernel");

    let good = compile("nano-boot", &[], "nano-boot")?;
    repo::publish_kernel(&directory, Version(0, 1, 2), &good)?;
    converse(&online, &disk, true, &newer, true)?;
    let serial = net_tests::serve(&disk, &["logger http 200"])?;
    contains(
        &serial,
        &["NANO loader.trial", "NANO update.confirmed disk=0"],
    )?;
    println!("ok setup::updates-the-kernel");

    // Un catálogo antiguo, aunque esté firmado, no deshace la actualización.
    repo::generate()?;
    let before = read(&disk)?;
    let old = [
        ("Qué instalar", "actualizar"),
        ("para continuar:", "SI"),
        ("volver a intentarlo", ""),
    ];
    let serial = converse(&online, &disk, true, &old, false)?;
    contains(&serial, &["NANO install=failed Downgrade"])?;
    if read(&disk)? != before {
        return Err("se instaló una versión anterior".into());
    }
    println!("ok setup::update-refuses-to-downgrade");

    // Un paquete alterado en el repositorio no llega al disco.
    let package = directory.join("httpd.npk");
    let good = fs::read(&package).map_err(|e| e.to_string())?;
    let mut bad = good.clone();
    bad[good.len() / 2] ^= 1;
    fs::write(&package, bad).map_err(|e| e.to_string())?;
    let blank = blank_disk("disk-setup-altered.img")?;
    let mut steps = answers("server");
    steps[3] = ("volver a intentarlo", "");
    let serial = converse(&online, &blank, true, &steps, false);
    fs::write(&package, good).map_err(|e| e.to_string())?;
    contains(
        &serial?,
        &[
            "NANO package.rejected name=httpd reason=Signature",
            "NANO install=failed RejectedPackage",
        ],
    )?;
    if read(&blank)?.iter().any(|&b| b != 0) {
        return Err("un paquete alterado llegó al disco".into());
    }
    println!("ok setup::rejects-an-altered-download");

    let without = [("volver a intentarlo", "")];
    let serial = converse(&online, &blank, false, &without, false)?;
    contains(
        &serial,
        &[
            "Red: no hay ningún adaptador",
            "NANO install=failed NoNetwork",
        ],
    )?;
    println!("ok setup::reports-missing-network");

    // Un nombre que no existe (o un anfitrión sin DNS) se dice claramente.
    let unknown = medium("nano-setup-name", format!("repo.invalid:{port}"), None)?;
    let serial = converse(&unknown, &blank, true, &without, false)?;
    contains(&serial, &["NANO install=failed Resolve("])?;
    println!("ok setup::reports-an-unknown-name");

    let packages = bundle(&["logger", "beacon"])?;
    let local = medium("nano-setup-local", host(port), Some(packages))?;
    let serial = converse(&local, &blank, false, &answers("monitor"), true)?;
    contains(&serial, &["NANO install=ok disk=0"])?;
    let args = disk_args(&blank, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::headless(None, &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["NANO READY"])?;
    contains(&run.serial, &["NANO package name=beacon"])?;
    println!("ok setup::installs-from-the-medium");

    // Las tarjetas Intel y Realtek que sabe emular QEMU.
    for (model, module) in [
        ("e1000", "intel-net"),
        ("e1000e", "intel-net"),
        ("igb", "intel-net"),
        ("rtl8139", "realtek-net"),
    ] {
        let disk = blank_disk("disk-nic.img")?;
        let args = disk_args(&disk, "");
        let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
        let device = format!("{model},netdev=n0");
        extra.extend([NETWORK[0], NETWORK[1], NETWORK[2], &device]);
        let run = qemu::converse(&online, &extra, &answers("server"), true, TIMEOUT)?;
        let active = format!("NANO module.{module}=active devices=1");
        contains(
            &run.serial,
            &[
                &active,
                "NANO net.ip=10.0.2.15 source=dhcp",
                "NANO install=ok disk=0",
            ],
        )
        .map_err(|e| format!("{model}: {e}"))?;
        println!("ok setup::installs-over-{model}");
    }
    Ok(())
}
