//! Ciclo completo: la ISO abre el instalador, instala desde el repositorio o
//! desde el propio medio, y el disco arranca sin conexión.

mod rollback;

use crate::app_tests;
use crate::install_tests::{blank_disk, disk_args, read};
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, compile, expect};
use crate::{net_tests, qemu, repo, root, tls};
use nano_kernel::fat32;
use nano_kernel::install::{Disk, DiskError};
use nano_kernel::module::Version;
use std::fs;
use std::net::{Ipv4Addr, UdpSocket};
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
        live: None,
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

/// El indicador de la consola del sistema instalado.
pub const PROMPT: &str = "$ ";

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
        ("What to install", selection),
        ("Target disk", "0"),
        ("to continue:", "YES"),
        ("press Enter to reboot", ""),
    ]
}

/// Solo las órdenes de la consola, sobre un sistema recién instalado.
pub fn console() -> Result<(), String> {
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    let iso = medium("nano-console", host(port), None)?;
    let disk = blank_disk("disk-console.img")?;
    converse(&iso, &disk, true, &answers("core"), true)?;
    app_tests::console("x86_64", |apps, typed| {
        let mut args = disk_args(&disk, "").to_vec();
        args.push("-drive".into());
        args.push(format!("file={},format=raw,if=none,id=a0", apps.display()));
        args.extend(["-device".into(), "virtio-blk-pci,drive=a0".into()]);
        let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
        extra.extend(NETWORK);
        qemu::answer(&extra, typed, TIMEOUT)
    })?;
    data_partition(&iso)?;
    live_session()
}

/// La live arranca en la consola y, sin ningún disco, tiene dónde escribir.
fn live_session() -> Result<(), String> {
    let iso = crate::live_iso("server")?.display().to_string();
    let extra = ["-cdrom", iso.as_str()];
    let typed = [
        (PROMPT, "df"),
        (PROMPT, "echo 'echo ran=$1' > /0/año && sh /0/año live"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    let serial = run.serial.replace('\r', "");
    contains(&serial, &["NANO live.volume=/0", "exFAT", "\nran=live"])?;
    println!("ok x86_64::live-writes-without-disks");
    // Desde la consola de la live a un disco vacío, sin red; después arranca
    // ese disco solo.
    let disk = blank_disk("disk-setup-nano.img")?;
    let args = disk_args(&disk, "");
    let installed: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut live = installed.clone();
    live.extend(["-cdrom", iso.as_str(), "-boot", "order=d"]);
    let typed = [
        (PROMPT, "ps"),
        (PROMPT, "setup-nano"),
        ("What to install", "server"),
        ("Target disk", "0"),
        ("Type YES", "YES"),
        ("press Enter to reboot", ""),
    ];
    let run = qemu::answer(&live, &typed, TIMEOUT)?;
    contains(&run.serial, &["httpd", "NANO install=ok disk=0"])?;
    let typed = [(PROMPT, "ps"), (PROMPT, "exit")];
    let run = qemu::answer(&installed, &typed, TIMEOUT)?;
    contains(&run.serial, &["httpd"])?;
    println!("ok x86_64::installs-from-the-live-session");
    usb_session(&usb_stick()?, "installs-from-a-usb-stick")?;
    // La ISO grabada tal cual en una memoria.
    usb_session(Path::new(&iso), "installs-from-a-written-iso")
}

/// Un disco en memoria, para preparar la imagen de una memoria USB.
struct Image(Vec<u8>);

impl Image {
    fn span(&mut self, sector: u64, length: usize) -> Result<&mut [u8], DiskError> {
        let at = sector as usize * 512;
        self.0.get_mut(at..at + length).ok_or(DiskError)
    }
}

impl Disk for Image {
    fn sectors(&self) -> u64 {
        self.0.len() as u64 / 512
    }

    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
        data.copy_from_slice(self.span(sector, data.len())?);
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
        self.span(sector, data.len())?.copy_from_slice(data);
        Ok(())
    }
}

/// Una memoria en FAT32 con `build/usb-live` copiado, como la que se prepara a
/// mano para un equipo de verdad.
fn usb_stick() -> Result<PathBuf, String> {
    const SECTORS: u32 = 128 << 11;
    let mut image = Image(vec![0; SECTORS as usize * 512]);
    let failed = |what: &str| format!("memoria USB: {what}");
    fat32::create(&mut image, 0, SECTORS).map_err(|_| failed("formato"))?;
    let volume = fat32::open(&mut image, 0).ok_or_else(|| failed("abrir"))?;
    for folder in ["EFI", "EFI/BOOT", "EFI/NANO"] {
        volume
            .mkdir(&mut image, folder.as_bytes())
            .map_err(|_| failed(folder))?;
    }
    for folder in ["EFI/BOOT", "EFI/NANO"] {
        let from = root().join("build/usb-live").join(folder);
        for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
            let data = std::fs::read(entry.path()).map_err(|e| e.to_string())?;
            volume
                .write(&mut image, path.as_bytes(), &data)
                .map_err(|_| failed(&path))?;
        }
    }
    let path = root().join("build/usb-live.img");
    std::fs::write(&path, image.0).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Arrancar de la memoria USB, no poder instalar encima de ella e instalar en
/// el otro disco, que después arranca sin la memoria.
fn usb_session(medium: &Path, name: &str) -> Result<(), String> {
    let stick = format!("file={},format=raw,if=none,id=s0", medium.display());
    let disk = blank_disk("disk-from-usb.img")?;
    let args = disk_args(&disk, "");
    let installed: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut live = installed.clone();
    live.extend(["-drive", &stick, "-device", "qemu-xhci"]);
    live.extend(["-device", "usb-storage,drive=s0"]);
    let typed = [
        (PROMPT, "setup-nano"),
        ("What to install", "server"),
        // La memoria misma, que es el disco 0: se rechaza.
        ("Target disk", "0"),
        ("Press Enter to try again", ""),
        ("What to install", "server"),
        ("Target disk", "1"),
        ("Type YES", "YES"),
        ("press Enter to reboot", ""),
    ];
    let run = qemu::answer(&live, &typed, TIMEOUT)?;
    let wanted = [
        "Disk 0 is the live medium.",
        "install=failed NoDisk",
        "NANO install=ok disk=1",
    ];
    contains(&run.serial.replace('\r', ""), &wanted)?;
    let typed = [(PROMPT, "ps"), (PROMPT, "exit")];
    let run = qemu::answer(&installed, &typed, TIMEOUT)?;
    contains(&run.serial, &["httpd"])?;
    println!("ok x86_64::{name}");
    Ok(())
}

/// En un disco con sitio, lo instalado guarda archivos sin otro disco.
fn data_partition(iso: &Path) -> Result<(), String> {
    let disk = root().join("build/disk-data.img");
    // Relleno de antemano: si no, Windows lo rellena al escribir al final, y el
    // controlador de disco se cansa de esperar.
    std::fs::File::create(&disk)
        .and_then(|mut f| {
            std::io::copy(
                &mut std::io::Read::take(std::io::repeat(0), 512 << 20),
                &mut f,
            )
        })
        .map_err(|e| e.to_string())?;
    let mut steps = answers("core").to_vec();
    // En un disco grande pregunta el formato: Enter deja exFAT.
    steps.insert(2, ("Data partition format", ""));
    converse(iso, &disk, true, &steps, true)?;
    let args = disk_args(&disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    for (order, wanted) in [
        ("mkdir /0/docs", "$ "),
        ("echo kept > /0/docs/note", "$ "),
        ("cat /0/docs/note", "\nkept"),
    ] {
        let typed = [(PROMPT, order), (PROMPT, "exit")];
        let run = qemu::answer(&extra, &typed, TIMEOUT)?;
        contains(&run.serial, &[wanted])?;
    }
    println!("ok x86_64::keeps-files-on-the-installed-disk");
    // Lo escrito en el editor sigue ahí tras reiniciar.
    let typed = [
        (PROMPT, "edit /0/docs/two"),
        // Dos líneas, Ctrl+O y Ctrl+X.
        ("^X", "first\nsecond\x0f\x18"),
        (PROMPT, "exit"),
    ];
    qemu::answer(&extra, &typed, TIMEOUT)?;
    let typed = [(PROMPT, "cat /0/docs/two"), (PROMPT, "exit")];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    contains(&run.serial.replace('\r', ""), &["\nfirst\nsecond"])?;
    println!("ok x86_64::edits-a-file");
    // Un script, y varias órdenes en una línea también tras una que falla al
    // cargar, que la lleva el kernel de cada arquitectura.
    let typed = [
        (
            PROMPT,
            "echo 'cat /0/docs/t*o && echo script=$1' > /0/docs/s",
        ),
        (PROMPT, "sh /0/docs/s done"),
        (PROMPT, "nosuch || free && echo chain=$?"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    let wanted = ["\nsecond", "\nscript=done", "mem.free_kib=", "\nchain=0"];
    contains(&run.serial.replace('\r', ""), &wanted)?;
    println!("ok x86_64::runs-scripts");
    // La ñ y los acentos, en nombres y contenido; y el teclado que se elige
    // sigue tras reiniciar.
    let typed = [
        (PROMPT, "echo 'pingüino en Cádiz' > /0/docs/año"),
        (PROMPT, "loadkeys es"),
        (PROMPT, "exit"),
    ];
    qemu::answer(&extra, &typed, TIMEOUT)?;
    let typed = [
        (PROMPT, "cat /0/docs/a*o"),
        (PROMPT, "loadkeys"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    contains(
        &run.serial.replace('\r', ""),
        &["\npingüino en Cádiz", "\nes\n"],
    )?;
    println!("ok x86_64::writes-spanish");
    // sort, uniq, diff, tar y man, sobre el disco de verdad.
    let typed = [
        (PROMPT, "mkdir -p /0/work/d /0/work/out && cd /0/work"),
        (PROMPT, "echo b > d/f && echo a >> d/f && echo a >> d/f"),
        (PROMPT, "sort d/f | uniq -c > n; cat n"),
        (PROMPT, "sort d/f > s; diff d/f s; echo differs=$?"),
        (PROMPT, "tar -cf t.tar d && tar -xf t.tar -C out"),
        (PROMPT, "sha256sum d/f out/d/f; man tar"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    let serial = run.serial.replace('\r', "");
    let wanted = [
        "\n      2 a\n      1 b",
        "differs=1",
        "  out/d/f",
        "tar -c|-x|-t",
    ];
    contains(&serial, &wanted)?;
    let sums: Vec<&str> = serial
        .lines()
        .filter(|l| l.ends_with("d/f") && l.find("  ") == Some(64))
        .map(|l| &l[..64])
        .collect();
    if sums.len() != 2 || sums[0] != sums[1] {
        return Err(format!("tar no devuelve lo mismo:\n{serial}"));
    }
    println!("ok x86_64::runs-everyday-commands");
    // El secreto sobrevive al reinicio y solo lo abre su contraseña.
    let typed = [
        (PROMPT, "vault set wifi"),
        ("Vault password: ", "correct horse"),
        ("Retype vault password: ", "correct horse"),
        ("Secret: ", "hunter2"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    if run.serial.contains("hunter2") {
        return Err(format!("el secreto se ve:\n{}", run.serial));
    }
    for (password, wanted) in [
        ("correct horse", "\nhunter2"),
        ("wrong horse", "vault: wrong password"),
    ] {
        let typed = [
            (PROMPT, "vault get wifi"),
            ("Vault password: ", password),
            (PROMPT, "exit"),
        ];
        let run = qemu::answer(&extra, &typed, TIMEOUT)?;
        contains(&run.serial, &[wanted])?;
    }
    println!("ok x86_64::keeps-secrets-encrypted");
    // El registro llega a otra máquina, que aquí es esta.
    let remote = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = remote.local_addr().map_err(|e| e.to_string())?.port();
    let policy = format!("echo log.remote = 10.0.2.2:{port} > /0/etc/security");
    let typed = [
        (PROMPT, "mkdir -p /0/etc"),
        (PROMPT, policy.as_str()),
        (PROMPT, "vault get wifi"),
        ("Vault password: ", "wrong horse"),
        (PROMPT, "echo sent"),
        (PROMPT, "exit"),
    ];
    let mut with_network = extra.clone();
    with_network.extend(NETWORK);
    qemu::answer(&with_network, &typed, TIMEOUT)?;
    remote
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    let mut datagram = [0; 1500];
    loop {
        let length = remote
            .recv(&mut datagram)
            .map_err(|e| format!("no llegó el registro: {e}"))?;
        let line = String::from_utf8_lossy(&datagram[..length]);
        if line.starts_with("<134>nano: ") && line.contains("type=vault-failed") {
            break;
        }
    }
    println!("ok x86_64::sends-the-log-elsewhere");
    Ok(())
}

/// Las tarjetas cableadas que sabe emular QEMU, y la de USB.
fn cards(online: &Path) -> Result<(), String> {
    for (model, module) in [
        ("e1000", "intel-net"),
        ("e1000e", "intel-net"),
        ("igb", "intel-net"),
        ("rtl8139", "realtek-net"),
        ("pcnet", "pcnet"),
        ("vmxnet3", "vmxnet3"),
        ("usb-net", "usb-input"),
    ] {
        let disk = blank_disk("disk-nic.img")?;
        let args = disk_args(&disk, "");
        let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
        let device = format!("{model},netdev=n0");
        extra.extend([NETWORK[0], NETWORK[1]]);
        if model == "usb-net" {
            extra.extend(["-device", "qemu-xhci"]);
        }
        extra.extend([NETWORK[2], &device]);
        let run = qemu::converse(online, &extra, &answers("server"), true, TIMEOUT)?;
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

/// Solo las tarjetas de red: `cargo xtask nics`.
pub fn nics() -> Result<(), String> {
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    cards(&medium("nano-setup-test", host(port), None)?)
}

/// Las interrupciones llegan a los controladores cargados.
fn device_interrupts(online: &Path) -> Result<(), String> {
    // Una interrupción llega a un controlador cargado.
    let disk = blank_disk("disk-irq.img")?;
    let args = disk_args(&disk, "");
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend(NETWORK);
    extra.extend(["-device", "edu"]);
    let run = qemu::converse(online, &extra, &answers("server"), true, TIMEOUT)?;
    contains(
        &run.serial,
        &["NANO module.edu=active", "NANO install=ok disk=0"],
    )
    .map_err(|e| format!("interrupción, instalar: {e}"))?;
    // El instalador no atiende interrupciones; el sistema instalado, sí.
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend(["-device", "edu"]);
    let run = qemu::answer(&extra, &[("$ ", "exit")], TIMEOUT)?;
    contains(&run.serial, &["NANO module.edu=active", "NANO irq=ok"])
        .map_err(|e| format!("interrupción: {e}"))?;
    println!("ok setup::interrupt");

    // Cada clase de disco que avisa: instala en él y arranca de él.
    for (name, device, wanted) in [
        ("nvme", "nvme,drive=d0,serial=nano", "device=1b36:0010"),
        ("ahci", "ide-hd,drive=d0", "device=8086:2922"),
        ("virtio-blk", "virtio-blk-pci,drive=d0", "device=1af4:10"),
    ] {
        let disk = blank_disk("disk-irq-kind.img")?;
        let drive = format!("file={},format=raw,if=none,id=d0", disk.display());
        let target = ["-drive", &drive, "-device", device];
        let extra = [&target[..], &NETWORK[..]].concat();
        let run = qemu::converse(online, &extra, &answers("server"), true, TIMEOUT)?;
        contains(&run.serial, &["NANO install=ok disk=0"])
            .map_err(|e| format!("{name}, instalar: {e}"))?;
        let run = qemu::answer(&target, &[("$ ", "exit")], TIMEOUT)?;
        contains(&run.serial, &[wanted]).map_err(|e| format!("{name}: {e}"))?;
        println!("ok setup::{name}-interrupts");
    }
    Ok(())
}

/// Solo las interrupciones: `cargo xtask irqs`.
pub fn irqs() -> Result<(), String> {
    let port = repo::serve(
        repo::generate()?,
        Ipv4Addr::LOCALHOST,
        0,
        repo::Log::default(),
    )?;
    device_interrupts(&medium("nano-setup-test", host(port), None)?)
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
    contains(&serial, &["== Nano OS installer ==", "Disk 0: 16 MiB"])?;
    if read(&disk)?.iter().any(|&b| b != 0) {
        return Err("se escribió sin confirmación".into());
    }
    println!("ok setup::opens-the-installer-and-asks-first");

    log.lock().map_err(|e| e.to_string())?.clear();
    let serial = converse(&online, &disk, true, &answers("server"), true)?;
    contains(
        &serial,
        &[
            "Network: ",
            "NANO net.ip=10.0.2.15 source=dhcp",
            "IP 10.0.2.15 (DHCP)",
            "driver virtio-pci (included in the ISO)",
            "driver virtio-blk (from the repository)",
            "driver virtio-net (included in the ISO)",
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
            "/secmon.npk",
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
    let typed = [
        (PROMPT, "help"),
        (PROMPT, "services"),
        (PROMPT, "memory"),
        (PROMPT, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    contains(
        &run.serial,
        &["commands: ", " cat ", "  1 logger", "NANO mem.free_kib="],
    )?;
    // El controlador descargado quedó en el disco.
    expect(
        &run,
        QEMU_SUCCESS,
        &[
            "NANO module.virtio-blk=active devices=1 source=package",
            "name=httpd no network",
            "NANO READY",
        ],
    )?;
    println!("ok setup::boots-from-disk-offline");

    // Parar y volver a abrir un servicio, y cortar con Ctrl+C un `ping`.
    let args = disk_args(&disk, "").to_vec();
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend(NETWORK);
    let prompt = "$ ";
    let typed = [
        (
            prompt,
            "systemctl stop httpd; systemctl status httpd || echo down=$?",
        ),
        (prompt, "systemctl start httpd && systemctl status httpd"),
        (prompt, "ps; kill 99 || echo none"),
        (prompt, "ping -c 60000 10.0.2.2 && echo finished"),
        ("icmp_seq=3 ", "\x03"),
        (prompt, "echo status=$?"),
        (prompt, "exit"),
    ];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    let shown = run.serial.replace('\r', "");
    contains(
        &shown,
        &[
            "NANO process.stopped",
            "\ndown=3\n",
            " running\n",
            " httpd\n",
            "\nnone\n",
            "^C\n",
            "\nstatus=130\n",
        ],
    )?;
    if shown.contains("\nfinished") {
        return Err(format!("el ping no se cortó:\n{shown}"));
    }
    println!("ok x86_64::controls-services-and-interrupts");

    let update = [
        ("What to install", "update"),
        ("to continue:", "YES"),
        ("What to install", ""),
    ];
    let before = read(&disk)?;
    let serial = converse(&online, &disk, true, &update, false)?;
    contains(&serial, &["NANO update=unchanged disk=0"])?;
    if read(&disk)? != before {
        return Err("se reescribió un disco al día".into());
    }
    println!("ok setup::update-does-nothing-when-current");

    // Sin reinstalar: se añade un perfil, arranca con él y se quita.
    let change = |command| {
        [
            ("What to install", command),
            ("to continue:", "YES"),
            ("press Enter to reboot", ""),
        ]
    };
    let serial = converse(&online, &disk, true, &change("add desktop"), true)?;
    contains(&serial, &["NANO change=ok disk=0"])?;
    let serial = net_tests::serve(&disk, &["desktop ready", "logger http 200"])?;
    contains(&serial, &["name=desktop", "name=secmon"])?;
    let serial = converse(&online, &disk, true, &change("remove desktop"), true)?;
    contains(&serial, &["NANO change=ok disk=0"])?;
    let serial = net_tests::serve(&disk, &["logger http 200", "NANO shell=ready"])?;
    if serial.contains("name=desktop") {
        return Err("el escritorio sigue instalado".into());
    }
    // Quitar `server` retira lo suyo, monitor incluido; se vuelve a poner.
    // Con `core` queda la consola para comprobarlo. Cada cambio queda a prueba
    // hasta que el disco arranca con él.
    let extra = extra_of(&disk);
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    for command in ["add core", "remove server"] {
        let serial = converse(&online, &disk, true, &change(command), true)?;
        contains(&serial, &["NANO change=ok disk=0"])?;
        let run = qemu::answer(&extra, &[(PROMPT, "services"), (PROMPT, "exit")], TIMEOUT)?;
        let server = run.serial.contains("name=secmon") || run.serial.contains("name=httpd");
        if server != (command == "add core") {
            return Err(format!(
                "`{command}` no cambió lo instalado:\n{}",
                run.serial
            ));
        }
    }
    // `core` no trae módulos y se queda: no cambia lo que arranca.
    let serial = converse(&online, &disk, true, &change("add server"), true)?;
    contains(&serial, &["NANO change=ok disk=0"])?;
    let serial = net_tests::serve(&disk, &["logger http 200", "NANO shell=ready"])?;
    contains(&serial, &["name=secmon"])?;
    println!("ok setup::adds-and-removes-a-profile");
    repo::publish_newer(&directory, "httpd", Version(0, 1, 1))?;
    let newer = [
        ("What to install", "update"),
        ("to continue:", "YES"),
        ("press Enter to reboot", ""),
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
    repo::publish_kernel(&directory, newer_kernel(1)?, &broken)?;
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
    repo::publish_kernel(&directory, newer_kernel(2)?, &good)?;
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
        ("What to install", "update"),
        ("to continue:", "YES"),
        ("try again", ""),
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
    steps[3] = ("try again", "");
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

    // Un servidor con otra clave: no se le llega a pedir nada.
    let asked = repo::Log::default();
    let other = repo::serve_with(
        directory.clone(),
        Ipv4Addr::LOCALHOST,
        0,
        asked.clone(),
        tls::impostor()?,
    )?;
    let impostor = medium("nano-setup-impostor", host(other), None)?;
    let serial = converse(&impostor, &blank, true, &[("try again", "")], false)?;
    contains(&serial, &["NANO install=failed Network(Tls("])?;
    if !asked.lock().map_err(|e| e.to_string())?.is_empty() {
        return Err("se pidió algo a un servidor con otra clave".into());
    }
    println!("ok setup::rejects-another-server-key");

    let without = [("try again", "")];
    let serial = converse(&online, &blank, false, &without, false)?;
    contains(
        &serial,
        &[
            "Network: no compatible adapter",
            "NANO install=failed NoNetwork",
        ],
    )?;
    println!("ok setup::reports-missing-network");

    // Un nombre que no existe (o un anfitrión sin DNS) se dice claramente.
    let unknown = medium("nano-setup-name", format!("repo.invalid:{port}"), None)?;
    let serial = converse(&unknown, &blank, true, &without, false)?;
    contains(&serial, &["NANO install=failed Resolve("])?;
    println!("ok setup::reports-an-unknown-name");

    let programs = repo::programs("server", nano_kernel::module::Arch::X86_64)?;
    let server = medium(
        "nanoos-server-offline",
        host(port),
        Some(bundle(&programs)?),
    )?;
    let alone = blank_disk("disk-setup-offline.img")?;
    let serial = converse(&server, &alone, false, &answers("server"), true)?;
    contains(&serial, &["NANO install=ok disk=0"])?;
    let args = disk_args(&alone, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let steps = [
        (PROMPT, "services"),
        // Un programa sin firma: el monitor debe avisar.
        (PROMPT, "echo x > /0/x"),
        (PROMPT, "/0/x"),
        (PROMPT, "services"),
        (PROMPT, "exit"),
    ];
    // Un volumen donde dejar ese programa.
    let data = root().join("build/disk-setup-alerts.img");
    crate::apps::disk(&data, &[])?;
    let drive = format!("file={},format=raw,if=none,id=a0", data.display());
    let mut with_data = extra.clone();
    with_data.extend(["-drive", &drive, "-device", "virtio-blk-pci,drive=a0"]);
    let run = qemu::answer(&with_data, &steps, TIMEOUT)?;
    expect(
        &run,
        QEMU_SUCCESS,
        &["name=httpd no network", "  1 logger", "NANO READY"],
    )?;
    contains(
        &run.serial,
        &["security monitor ready", "alert time=", "type=unsigned"],
    )?;
    println!("ok setup::installs-a-profile-offline");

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

    // Solo la consola: ningún programa.
    let blank = blank_disk("disk-core.img")?;
    let serial = converse(&online, &blank, true, &answers("core"), true)?;
    contains(&serial, &["NANO install=ok disk=0"])?;
    let args = disk_args(&blank, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let typed = [(PROMPT, "services"), (PROMPT, "exit")];
    let run = qemu::answer(&extra, &typed, TIMEOUT)?;
    contains(&run.serial, &["NANO shell=ready", "NANO READY"])?;
    if run.serial.contains("NANO process.spawn") {
        return Err("el perfil core arrancó programas".into());
    }
    println!("ok setup::core-is-only-the-console");
    app_tests::run("x86_64", |apps, typed| {
        let mut args = disk_args(&blank, "").to_vec();
        args.push("-drive".into());
        args.push(format!("file={},format=raw,if=none,id=a0", apps.display()));
        args.extend(["-device".into(), "virtio-blk-pci,drive=a0".into()]);
        let extra: Vec<&str> = args.iter().map(String::as_str).collect();
        qemu::answer(&extra, typed, TIMEOUT)
    })?;
    console()?;
    cards(&online)?;

    device_interrupts(&online)?;

    // La misma tarjeta USB de QEMU, hablando RNDIS.
    let media = Media {
        live: None,
        initrd: None,
        packages: None,
        install: None,
        remove: None,
        model: None,
        setup: Some(host(port)),
    };
    let rndis = build_media("nano-setup-rndis", Some("selftest-rndis"), media)?.iso;
    let disk = blank_disk("disk-nic.img")?;
    let args = disk_args(&disk, "");
    let mut extra: Vec<&str> = args.iter().map(String::as_str).collect();
    extra.extend([NETWORK[0], NETWORK[1], "-device", "qemu-xhci"]);
    extra.extend([NETWORK[2], "usb-net,netdev=n0"]);
    let run = qemu::converse(&rndis, &extra, &answers("server"), true, TIMEOUT)?;
    contains(
        &run.serial,
        &[
            "NANO usb.network=rndis",
            "NANO net.ip=10.0.2.15 source=dhcp",
            "NANO install=ok disk=0",
        ],
    )
    .map_err(|e| format!("rndis: {e}"))?;
    println!("ok setup::installs-over-rndis");
    Ok(())
}

/// Una versión de kernel `patches` por encima de la de este árbol.
fn newer_kernel(patches: u16) -> Result<Version, String> {
    let mut parts = env!("CARGO_PKG_VERSION").split('.').map(str::parse::<u16>);
    let mut part = || parts.next().and_then(Result::ok).ok_or("versión del árbol");
    Ok(Version(part()?, part()?, part()? + patches))
}
