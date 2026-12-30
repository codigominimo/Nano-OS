//! Macromódulos: instalar, servir HTTP desde el disco y desinstalar.

use crate::install_tests::{blank_disk, disk_args, read};
use crate::setup_tests::PROMPT;
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, expect, qemu, within_budget};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Paquetes de todos los macromódulos.
pub const REPOSITORY: [&str; 6] = [
    "logger",
    "httpd",
    "beacon",
    "secmon",
    "storyteller",
    "desktop",
];

pub fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    Ok(address.port())
}

/// Red de usuario de QEMU con el puerto 80 accesible solo desde este equipo.
pub fn net_args(port: u16) -> [String; 4] {
    [
        "-netdev".into(),
        format!("user,id=n0,restrict=on,hostfwd=tcp:127.0.0.1:{port}-10.0.2.15:80"),
        "-device".into(),
        "virtio-net-pci,netdev=n0".into(),
    ]
}

fn get(port: u16, path: &str) -> Result<String, String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let limit = Duration::from_secs(10);
    let exchange = || -> std::io::Result<String> {
        let mut stream = TcpStream::connect_timeout(&address, limit)?;
        stream.set_read_timeout(Some(limit))?;
        write!(stream, "GET {path} HTTP/1.0\r\nHost: nano\r\n\r\n")?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    };
    exchange().map_err(|e| format!("GET {path}: {e}"))
}

pub fn check_site(port: u16) -> Result<(), String> {
    let big = "n".repeat(3000);
    // La página se repite: el servidor sigue tras cada conexión.
    for (path, status, body) in [
        ("/", "200 OK", "<h1>Nano OS</h1>"),
        ("/big", "200 OK", big.as_str()),
        ("/otra", "404 Not Found", "not found"),
        ("/", "200 OK", "<h1>Nano OS</h1>"),
    ] {
        let response = get(port, path)?;
        let ok = response.starts_with(&format!("HTTP/1.0 {status}\r\n")) && response.contains(body);
        if !ok {
            return Err(format!("GET {path}: {response:?}"));
        }
    }
    Ok(())
}

/// Arranca del disco con red, comprueba el sitio y devuelve la consola.
pub fn serve(disk: &Path, wanted: &[&str]) -> Result<String, String> {
    let port = free_port()?;
    let args = [&disk_args(disk, "")[..], &net_args(port)].concat();
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    qemu::serve(None, &extra, "NANO net.listening", wanted, TIMEOUT, || {
        check_site(port)
    })
}

fn boot(iso: Option<&Path>, disk: &Path, wanted: &[&str]) -> Result<String, String> {
    let args = disk_args(disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::headless(iso, &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, wanted)?;
    Ok(run.serial)
}

fn absent(serial: &str, unwanted: &str) -> Result<(), String> {
    match serial.contains(unwanted) {
        true => Err(format!("no debía aparecer `{unwanted}`:\n{serial}")),
        false => Ok(()),
    }
}

fn medium(name: &str, install: Option<&str>, remove: Option<&str>) -> Result<PathBuf, String> {
    let packages = match install {
        Some(_) => Some(bundle(&REPOSITORY)?),
        None => None,
    };
    let media = Media {
        live: None,
        initrd: None,
        packages,
        install,
        remove,
        setup: None,
        model: None,
    };
    Ok(build_media(name, None, media)?.iso)
}

pub fn run() -> Result<(), String> {
    let both = medium("nano-install-both", Some("server monitor"), None)?;
    let remove_monitor = medium("nano-remove-monitor", None, Some("monitor"))?;
    let remove_server = medium("nano-remove-server", None, Some("server"))?;
    let disk = blank_disk("disk-net.img")?;

    boot(
        Some(&both),
        &disk,
        &[
            "NANO install.package name=logger",
            "NANO install.package name=httpd",
            "NANO install.package name=beacon",
            "NANO install=ok disk=0",
        ],
    )?;
    println!("ok net::installs-two-macromodules");

    let serial = serve(
        &disk,
        &["logger heartbeat", "logger http 200", "logger http 404"],
    )?;
    within_budget(&serial)?;
    println!("ok net::serves-http-from-disk");

    boot(Some(&remove_monitor), &disk, &["NANO remove=ok disk=0"])?;
    let serial = serve(&disk, &["logger http 200"])?;
    absent(&serial, "beacon")?;
    absent(&serial, "heartbeat")?;
    println!("ok net::removal-keeps-the-shared-package");

    // Sin tarjeta, el servidor termina y el arranque acaba.
    let args = disk_args(&disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::answer(&extra, &[(PROMPT, "exit")], TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, &["name=httpd no network", "NANO READY"])?;
    println!("ok net::without-network-card");

    boot(
        Some(&remove_monitor),
        &disk,
        &["NANO remove=failed UnknownProfile"],
    )?;
    boot(Some(&remove_server), &disk, &["NANO remove=ok disk=0"])?;
    let serial = boot(None, &disk, &["NANO READY"])?;
    absent(&serial, "process.spawn")?;
    println!("ok net::removing-the-last-leaves-the-base");

    let blank = blank_disk("disk-blank.img")?;
    boot(
        Some(&remove_server),
        &blank,
        &["NANO remove=failed NotInstalled"],
    )?;
    if read(&blank)?.iter().any(|&b| b != 0) {
        return Err("la retirada escribió en un disco ajeno".into());
    }
    println!("ok net::removal-ignores-other-disks");
    Ok(())
}
