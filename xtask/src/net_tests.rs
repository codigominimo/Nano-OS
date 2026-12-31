//! Macromódulos: instalar, servir HTTP desde el disco y desinstalar.

use crate::install_tests::{blank_disk, disk_args, read};
use crate::setup_tests::PROMPT;
use crate::{Media, QEMU_SUCCESS, TIMEOUT, build_media, bundle, expect, qemu, within_budget};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Paquetes de todos los macromódulos.
pub const REPOSITORY: [&str; 7] = [
    "secids",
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
    // Conexiones abiertas que no piden nada: no deben hacer esperar a las demás.
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let idle: Vec<TcpStream> = (0..3)
        .filter_map(|_| TcpStream::connect(address).ok())
        .collect();
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    get(port, "/")?;
    let waited = start.elapsed();
    if idle.len() != 3 || waited > Duration::from_millis(900) {
        return Err(format!("una conexión parada retrasó a otra: {waited:?}"));
    }
    drop(idle);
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

/// La respuesta entera a `line`.
fn fetch(port: u16, line: &str) -> Result<Vec<u8>, String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let exchange = || -> std::io::Result<Vec<u8>> {
        let mut stream = TcpStream::connect(address)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        write!(stream, "{line} HTTP/1.0\r\n\r\n")?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response)?;
        Ok(response)
    };
    exchange().map_err(|e| format!("{line}: {e}"))
}

/// El servidor web sirve los archivos de `www`, sin límite de tamaño, y rechaza
/// lo que no debe.
pub fn web() -> Result<(), String> {
    let big: Vec<u8> = (0..600_000_u32).map(|i| (i % 251) as u8).collect();
    let data = crate::root().join("build/disk-web.img");
    let files: [(&str, &[u8]); 2] = [("www/index.html", b"from disk"), ("www/big.bin", &big)];
    crate::apps::disk(&data, &files)?;
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "httpd"])?),
        install: None,
        remove: None,
        setup: None,
        model: None,
    };
    let iso = build_media("nano-web", None, media)?.iso;
    let port = free_port()?;
    let drive = format!("file={},format=raw,if=none,id=w0", data.display());
    let net = net_args(port);
    let mut extra: Vec<&str> = net.iter().map(String::as_str).collect();
    extra.extend(["-drive", &drive, "-device", "virtio-blk-pci,drive=w0"]);
    let client = || {
        let expect = |line: &str, status: &str, body: &[u8]| {
            let got = fetch(port, line)?;
            let start = format!("HTTP/1.0 {status}\r\n");
            match got.starts_with(start.as_bytes()) && got.ends_with(body) {
                true => Ok(()),
                false => Err(format!("{line}: {} bytes", got.len())),
            }
        };
        expect("GET /", "200 OK", b"\r\n\r\nfrom disk")?;
        // Una descarga que nadie lee no hace esperar a las demás.
        let mut stalled =
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).map_err(|e| e.to_string())?;
        write!(stalled, "GET /big.bin HTTP/1.0\r\n\r\n").map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_millis(300));
        expect("GET /", "200 OK", b"from disk")?;
        drop(stalled);
        expect("GET /big.bin", "200 OK", &big)?;
        expect("HEAD /", "200 OK", b"\r\n\r\n")?;
        expect("GET /../secret", "403 Forbidden", b"")?;
        expect("POST /", "405 Method Not Allowed", b"")?;
        expect("GET /none", "404 Not Found", b"not found\n")
    };
    qemu::serve(
        Some(&iso),
        &extra,
        "NANO net.listening",
        &["logger http 403", "logger http 405"],
        TIMEOUT * 3,
        client,
    )?;
    println!("ok net::serves-files-from-disk");
    Ok(())
}

fn boot(iso: Option<&Path>, disk: &Path, wanted: &[&str]) -> Result<String, String> {
    let args = disk_args(disk, "");
    let extra: Vec<&str> = args.iter().map(String::as_str).collect();
    let run = qemu::headless(iso, &extra, TIMEOUT)?;
    expect(&run, QEMU_SUCCESS, wanted)?;
    Ok(run.serial)
}

/// Trama TCP SYN de `source` al puerto `port` de Nano.
fn syn(source: [u8; 4], port: u16) -> Vec<u8> {
    let sum = |parts: &[&[u8]]| {
        let mut total: u32 = parts
            .iter()
            .flat_map(|p| p.chunks(2))
            .map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
            .sum();
        while total >> 16 != 0 {
            total = (total & 0xFFFF) + (total >> 16);
        }
        (!(total as u16)).to_be_bytes()
    };
    let us = [10, 0, 2, 15];
    let mut tcp = [0; 20];
    tcp[..2].copy_from_slice(&4000_u16.to_be_bytes());
    tcp[2..4].copy_from_slice(&port.to_be_bytes());
    tcp[12] = 5 << 4;
    tcp[13] = 2;
    let pseudo = [&source[..], &us, &[0, 6, 0, 20]].concat();
    let check = sum(&[&pseudo, &tcp]);
    tcp[16..18].copy_from_slice(&check);
    let mut ip = [
        0x45, 0, 0, 40, 0, 0, 0, 0, 64, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    ip[12..16].copy_from_slice(&source);
    ip[16..].copy_from_slice(&us);
    let check = sum(&[&ip]);
    ip[10..12].copy_from_slice(&check);
    // La MAC que QEMU da a la tarjeta, y una inventada para el atacante.
    let ethernet = [
        0x52, 0x54, 0, 0x12, 0x34, 0x56, 2, 0, 0, 0, 0, source[3], 8, 0,
    ];
    [&ethernet[..], &ip, &tcp].concat()
}

/// Si Nano contesta a un SYN al puerto 80 desde `source`.
fn answered(wire: &mut TcpStream, source: [u8; 4]) -> std::io::Result<bool> {
    send(wire, &syn(source, 80))?;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        let mut length = [0; 4];
        if wire.read_exact(&mut length).is_err() {
            break;
        }
        let mut frame = vec![0; u32::from_be_bytes(length) as usize];
        wire.read_exact(&mut frame)?;
        if frame.len() >= 54 && frame[23] == 6 && frame[30..34] == source && frame[47] == 0x12 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn send(wire: &mut TcpStream, frame: &[u8]) -> std::io::Result<()> {
    wire.write_all(&(frame.len() as u32).to_be_bytes())?;
    wire.write_all(frame)
}

/// Un escaneo desde otra máquina de la red: se bloquea solo a ese origen, y el
/// bloqueo caduca.
pub fn scan() -> Result<(), String> {
    let media = Media {
        live: None,
        initrd: None,
        packages: Some(bundle(&["logger", "httpd", "secids", "secmon"])?),
        install: None,
        remove: None,
        setup: None,
        model: None,
    };
    let iso = build_media("nano-scan", None, media)?.iso;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    // La red de usuario da la dirección; por el otro cable llega el atacante.
    let socket = format!("socket,id=s0,connect=127.0.0.1:{port}");
    let extra = [
        "-netdev",
        "user,id=u0,restrict=on",
        "-netdev",
        &socket,
        "-netdev",
        "hubport,id=h0,hubid=0",
        "-netdev",
        "hubport,id=h1,hubid=0,netdev=u0",
        "-netdev",
        "hubport,id=h2,hubid=0,netdev=s0",
        "-device",
        "virtio-net-pci,netdev=h0",
    ];
    let attack = || {
        let run = || -> std::io::Result<()> {
            let (mut wire, _) = listener.accept()?;
            wire.set_read_timeout(Some(Duration::from_secs(1)))?;
            let attacker = [10, 0, 2, 77];
            let other = [10, 0, 2, 88];
            let expect = |ok: bool, what: &str| match ok {
                true => Ok(()),
                false => Err(std::io::Error::other(what.to_string())),
            };
            expect(
                answered(&mut wire, attacker)?,
                "sin respuesta antes del escaneo",
            )?;
            for port in 20..30 {
                send(&mut wire, &syn(attacker, port))?;
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_secs(1));
            expect(!answered(&mut wire, attacker)?, "el escáner sigue atendido")?;
            // La conexión de prueba anterior se corta por lenta.
            std::thread::sleep(Duration::from_secs(2));
            expect(
                answered(&mut wire, other)?,
                "se bloqueó a quien no escaneaba",
            )?;
            std::thread::sleep(Duration::from_secs(62));
            expect(answered(&mut wire, attacker)?, "el bloqueo no caducó")
        };
        run().map_err(|e| e.to_string())
    };
    qemu::serve(
        Some(&iso),
        &extra,
        "NANO net.listening",
        &["port scan: source blocked", "type=source-blocked"],
        TIMEOUT * 3,
        attack,
    )?;
    println!("ok net::port-scan-is-blocked-for-a-while");
    Ok(())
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
    web()?;
    scan()?;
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
