//! Repositorio de paquetes generado desde este árbol: catálogo firmado a partir
//! de los manifiestos y un paquete por módulo. El servidor es una herramienta
//! del equipo anfitrión; el sistema no lleva servidor.

use crate::{
    compile, compile_driver, compile_elf_driver, compile_elf_program, compile_program, root, sign,
    tls,
};
use ed25519_dalek::{Signer, SigningKey};
use nano_kernel::catalog::{self, Catalog};
use nano_kernel::module::{Arch, Kind, Version};
use nano_kernel::package::{
    ARCH_AARCH64, ARCH_AARCH64_DRIVER, ARCH_FIRMWARE, ARCH_RISCV64, ARCH_RISCV64_DRIVER,
    ARCH_X86_64, ARCH_X86_64_KERNEL,
};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Todos los manifiestos, en orden fijo, tras la cabecera.
fn text() -> Result<String, String> {
    // Los manifiestos pueden estar en subcarpetas (controladores por área).
    let mut files = Vec::new();
    let mut pending = vec![
        root().join("crates/modules"),
        root().join("crates/macro-modules"),
    ];
    while let Some(directory) = pending.pop() {
        let entries =
            fs::read_dir(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            let extension = path.extension().and_then(|e| e.to_str());
            if path.is_dir() {
                pending.push(path);
            } else if matches!(extension, Some("nmf" | "nmm")) {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut text = format!("{}\n", catalog::HEADER);
    for path in files {
        let part = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Un salto de línea de Windows no cambia el catálogo firmado.
        text.push_str(&part.replace('\r', ""));
        text.push('\n');
    }
    Ok(text)
}

pub fn parsed() -> Result<Catalog, String> {
    catalog::parse(&text()?).map_err(|e| format!("manifiestos: {e:?}"))
}

fn signed_catalog(key: &SigningKey) -> Result<Vec<u8>, String> {
    parsed()?;
    let mut data = text()?.into_bytes();
    let signature = key.sign(&data).to_bytes();
    data.extend(signature);
    Ok(data)
}

pub fn catalog() -> Result<Vec<u8>, String> {
    signed_catalog(&sign::key()?)
}

/// Controladores que se distribuyen como paquete, con su versión.
pub fn packaged_drivers() -> Result<Vec<(&'static str, Version)>, String> {
    Ok(parsed()?
        .items
        .iter()
        .filter(|i| i.manifest.kind == Kind::Driver && !i.builtin)
        // Los de paquete PE: solo los que existen para x86-64.
        .filter(|i| i.manifest.archs.contains(&Arch::X86_64))
        .map(|i| (i.manifest.name, i.manifest.version))
        .collect())
}

/// Los programas que instala un perfil en `arch`, sin controladores.
pub fn programs(profile: &str, arch: Arch) -> Result<Vec<&'static str>, String> {
    let catalog = parsed()?;
    let plan = catalog
        .plan(&[profile], &[], arch, nano_abi::VERSION as u16, 1)
        .map_err(|e| format!("{profile}: {e:?}"))?;
    Ok(plan
        .iter()
        .filter(|i| !i.builtin && i.manifest.kind != Kind::Driver)
        .map(|i| i.manifest.name)
        .collect())
}

/// El catálogo y los paquetes que un medio `virt` lleva para no descargar:
/// todos los controladores de la arquitectura y los programas del perfil.
pub fn carried(profile: &str, arch: Arch, suffix: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let out = generate()?;
    let read = |name: String| fs::read(out.join(&name)).map_err(|e| format!("{name}: {e}"));
    let mut names = programs(profile, arch)?;
    for item in parsed()?.items {
        let manifest = item.manifest;
        if manifest.kind == Kind::Driver && !item.builtin && manifest.archs.contains(&arch) {
            names.push(manifest.name);
        }
    }
    let mut bundle = Vec::new();
    for name in names {
        bundle.extend(read(format!("{name}.{suffix}.npk"))?);
    }
    bundle.extend(firmware()?);
    Ok((read("catalog".into())?, bundle))
}

/// Los archivos de `firmware/`, firmados; el nombre del archivo, de hasta 16
/// bytes, es el que pide el controlador.
pub fn firmware() -> Result<Vec<u8>, String> {
    let key = sign::key()?;
    let mut bundle = Vec::new();
    let Ok(entries) = fs::read_dir(root().join("firmware")) else {
        return Ok(bundle);
    };
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| n.len() <= 16)
            .ok_or("firmware: nombre de más de 16 bytes")?;
        let data = fs::read(&path).map_err(|e| format!("{name}: {e}"))?;
        let version = Version(1, 0, 0);
        bundle.extend(sign::driver_for(&key, name, version, ARCH_FIRMWARE, &data));
    }
    Ok(bundle)
}

/// Genera `build/repo` con el catálogo y los paquetes.
pub fn generate() -> Result<PathBuf, String> {
    // Las pruebas en paralelo comparten la carpeta y la clave.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().map_err(|e| e.to_string())?;
    let key = sign::key()?;
    let out = root().join("build").join("repo");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let write = |name: &str, data: &[u8]| {
        fs::write(out.join(name), data).map_err(|e| format!("{name}: {e}"))
    };
    write("catalog", &signed_catalog(&key)?)?;
    for item in parsed()?.items {
        let manifest = item.manifest;
        if manifest.kind == Kind::Driver {
            continue;
        }
        let name = manifest.name;
        let program = compile_program(name)?;
        let package = sign::driver_for(&key, name, manifest.version, ARCH_X86_64, &program);
        write(&format!("{name}.npk"), &package)?;
        for (arch, suffix, code) in [
            (Arch::Aarch64, "aarch64", ARCH_AARCH64),
            (Arch::Riscv64, "riscv64", ARCH_RISCV64),
        ] {
            if manifest.archs.contains(&arch) {
                let elf = compile_elf_program(name, suffix)?;
                let package = sign::driver_for(&key, name, manifest.version, code, &elf);
                write(&format!("{name}.{suffix}.npk"), &package)?;
            }
        }
    }
    for (name, version) in packaged_drivers()? {
        let package = sign::driver(&key, name, version, &compile_driver(name)?);
        write(&format!("{name}.npk"), &package)?;
    }
    // El kernel, con la versión de este árbol.
    let mut parts = env!("CARGO_PKG_VERSION").split('.').map(str::parse);
    let mut part = || parts.next().and_then(Result::ok).ok_or("versión del árbol");
    let version = Version(part()?, part()?, part()?);
    publish_kernel(&out, version, &compile("nano-boot", &[], "nano-boot")?)?;
    // Los controladores que el manifiesto declara también para otra arquitectura.
    let others = [
        (Arch::Aarch64, "aarch64", ARCH_AARCH64_DRIVER),
        (Arch::Riscv64, "riscv64", ARCH_RISCV64_DRIVER),
    ];
    for item in parsed()?.items {
        let manifest = item.manifest;
        if manifest.kind != Kind::Driver || item.builtin {
            continue;
        }
        for (arch, suffix, code) in others {
            if !manifest.archs.contains(&arch) {
                continue;
            }
            let elf = compile_elf_driver(manifest.name, suffix)?;
            let package = sign::driver_for(&key, manifest.name, manifest.version, code, &elf);
            write(&format!("{}.{suffix}.npk", manifest.name), &package)?;
        }
    }
    Ok(out)
}

/// Publica en `directory` una versión posterior de un módulo, para probar la
/// actualización.
pub fn publish_newer(directory: &Path, name: &str, version: Version) -> Result<(), String> {
    let key = sign::key()?;
    let old = format!("name = {name}\nversion = 0.1.0");
    let new = format!(
        "name = {name}\nversion = {}.{}.{}",
        version.0, version.1, version.2
    );
    let text = text()?;
    if !text.contains(&old) {
        return Err(format!("no está el manifiesto de {name}"));
    }
    let mut data = text.replace(&old, &new).into_bytes();
    let signature = key.sign(&data).to_bytes();
    data.extend(signature);
    fs::write(directory.join("catalog"), data).map_err(|e| e.to_string())?;
    let program = compile_program(name)?;
    let package = sign::driver_for(&key, name, version, ARCH_X86_64, &program);
    fs::write(directory.join(format!("{name}.npk")), package).map_err(|e| e.to_string())
}

/// Publica `efi` como el kernel de la versión `version`.
pub fn publish_kernel(directory: &Path, version: Version, efi: &[u8]) -> Result<(), String> {
    let mut data = Vec::new();
    data.extend((nano_abi::VERSION as u16).to_le_bytes());
    data.extend((nano_driver::VERSION as u16).to_le_bytes());
    data.extend(efi);
    let package = sign::driver_for(&sign::key()?, "kernel", version, ARCH_X86_64_KERNEL, &data);
    fs::write(directory.join("kernel.npk"), package).map_err(|e| e.to_string())
}

/// Rutas pedidas, en orden.
pub type Log = Arc<Mutex<Vec<String>>>;

fn answer(
    socket: TcpStream,
    directory: &Path,
    log: &Log,
    config: Arc<rustls::ServerConfig>,
) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let connection = rustls::ServerConnection::new(config).map_err(std::io::Error::other)?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let mut reader = BufReader::new(&mut stream);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 && line.trim_end() != "" {
        line.clear();
    }
    let path = request.split_whitespace().nth(1).unwrap_or_default();
    if let Ok(mut log) = log.lock() {
        log.push(path.into());
    }
    let name = path.trim_start_matches('/');
    // Solo nombres planos: nada fuera del directorio.
    let plain = !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    let (status, body) = match plain.then(|| fs::read(directory.join(name))) {
        Some(Ok(body)) => ("200 OK", body),
        _ => ("404 Not Found", Vec::new()),
    };
    write!(
        stream,
        "HTTP/1.0 {status}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(&body)?;
    stream.conn.send_close_notify();
    stream.flush()
}

/// Sirve `directory` en `address` mientras viva el proceso. Con puerto 0 elige
/// uno libre. Devuelve el puerto.
pub fn serve(directory: PathBuf, address: Ipv4Addr, port: u16, log: Log) -> Result<u16, String> {
    serve_with(directory, address, port, log, tls::server()?)
}

/// Como `serve`, con otra configuración TLS.
pub fn serve_with(
    directory: PathBuf,
    address: Ipv4Addr,
    port: u16,
    log: Log,
    config: Arc<rustls::ServerConfig>,
) -> Result<u16, String> {
    let listener = TcpListener::bind((address, port)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // Un cliente que se corta no detiene el servidor.
            let _ = answer(stream, &directory, &log, config.clone());
        }
    });
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nano_kernel::module::{Arch, Version};

    #[test]
    fn bus_prefixes_still_match() {
        let catalog = parsed().unwrap();
        let find = |name| {
            catalog
                .items
                .iter()
                .find(|i| i.manifest.name == name)
                .unwrap()
        };
        assert_eq!(find("nvme").manifest.classes, [(1, 8, 2)]);
        assert_eq!(find("virtio-gpu").manifest.hardware, [(0x1af4, 0x1050)]);
    }

    #[test]
    fn every_driver_says_what_it_does_and_where_it_was_tested() {
        for item in parsed().unwrap().items {
            let (name, details) = (item.manifest.name, &item.details);
            if item.manifest.kind == Kind::Driver {
                assert!(details.vendor.is_some(), "{name}: vendor");
                assert!(!details.capabilities.is_empty(), "{name}: capabilities");
                assert!(details.limits.is_some(), "{name}: limits");
            }
        }
    }

    #[test]
    fn every_macro_module_resolves() {
        let catalog = parsed().unwrap();
        assert!(catalog.macros.len() >= 4);
        for found in &catalog.macros {
            catalog
                .plan(
                    &[found.name],
                    &[],
                    Arch::X86_64,
                    nano_abi::VERSION as u16,
                    1,
                )
                .unwrap();
        }
        // `sign::package` firma siempre esta versión.
        let programs = catalog
            .items
            .iter()
            .filter(|i| i.manifest.kind != Kind::Driver);
        for item in programs {
            assert_eq!(item.manifest.version, Version(0, 1, 0));
        }
    }
}
