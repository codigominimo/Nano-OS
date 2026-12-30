//! El paquete de aplicación `.nano`: `NANOAPP1`, longitud del manifiesto (u32),
//! manifiesto de texto y, seguidos, los ficheros que declara. No se desempaqueta:
//! instalado sigue siendo un solo archivo.
//!
//! ```text
//! id=nano.calculator
//! version=1.0.0
//! abi=1
//! runtime=native
//! requires=console
//! exec=x86_64 <bytes> <sha256>
//! res=help.txt <bytes> <sha256>
//! ```
//!
//! Opcionales: `name`, `description`, `author`, `type`, `min_os` y
//! `permissions`.
//!
//! Los resúmenes solo detectan un archivo dañado: no dicen quién lo hizo.

use crate::{elf, exec};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::{APP_ABI, APP_ABI_MIN, tr};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"NANOAPP1";
/// La firma va al final: esta marca y 64 bytes Ed25519 sobre [`signed_message`].
const SEAL: &[u8; 8] = b"NANOSIG1";
pub const SEAL_BYTES: usize = 72;

/// La firma del final de `data`, si la lleva.
pub fn seal_of(data: &[u8]) -> Option<&[u8; 64]> {
    let tail = data.get(data.len().checked_sub(SEAL_BYTES)?..)?;
    tail.strip_prefix(SEAL)?.try_into().ok()
}

/// Lo que se firma de un paquete: la cabecera y el manifiesto, que lleva el
/// resumen de cada archivo.
fn package_message(header: &[u8], manifest: &[u8]) -> Vec<u8> {
    let digest = Sha256::new().chain_update(header).chain_update(manifest);
    [&b"nano-app"[..], &digest.finalize()].concat()
}

/// Lo que se firma de un ejecutable suelto, dado el resumen de su contenido.
pub fn binary_message(digest: &[u8]) -> Vec<u8> {
    [&b"nano-bin"[..], digest].concat()
}

/// Lo que hay que firmar de `data`, sin firma: un paquete o un ejecutable.
pub fn signed_message(data: &[u8]) -> Vec<u8> {
    let package = data.strip_prefix(MAGIC).and_then(|rest| {
        let length = u32::from_le_bytes(*rest.first_chunk()?) as usize;
        let end = 12_usize.checked_add(length)?;
        Some(package_message(data.get(..12)?, data.get(12..end)?))
    });
    package.unwrap_or_else(|| binary_message(&Sha256::digest(data)))
}

/// `data` con su firma al final.
pub fn seal(mut data: Vec<u8>, signature: &[u8; 64]) -> Vec<u8> {
    data.extend_from_slice(SEAL);
    data.extend_from_slice(signature);
    data
}
/// Lo que ofrece el sistema a una aplicación; `requires` no puede pedir más.
pub const PROVIDED: &[&str] = &["console", "files", "display"];
/// Lo que puede declarar `permissions`; el kernel niega lo que no se declare.
pub const FILES_READ: &str = "files.read";
pub const FILES_WRITE: &str = "files.write";
/// Toda la pantalla, el teclado y el ratón.
pub const DISPLAY: &str = "display";
pub const PERMISSIONS: &[&str] = &[FILES_READ, FILES_WRITE, DISPLAY];
pub const TYPES: &[&str] = &["console", "desktop", "service", "game"];
/// La versión del sistema, contra la que se compara `min_os`.
pub const OS_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Las claves opcionales, de una sola línea.
const EXTRA: &[&str] = &["name", "description", "author", "type", "min_os"];

/// La arquitectura de este sistema, como se escribe en el manifiesto, y su ELF.
pub const THIS: (&str, u16) = if cfg!(target_arch = "aarch64") {
    ("arm64", elf::AARCH64)
} else if cfg!(target_arch = "riscv64") {
    ("riscv64", elf::RISCV)
} else {
    ("x86_64", elf::X86_64)
};

pub type Version = (u16, u16, u16);

#[derive(Debug, PartialEq, Eq)]
pub enum Bad {
    /// No es un paquete, está cortado o le sobra algo.
    Format,
    Manifest,
    /// Un fichero no coincide con su resumen.
    Damaged,
    /// Un nombre de recurso que se sale del paquete.
    Path,
    Abi(u32),
    Runtime(String),
    Missing(String),
    NoArch,
    /// Pide un sistema más nuevo.
    System(String),
    Permission(String),
    Program(exec::Reject),
}

impl core::fmt::Display for Bad {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Bad::Format => f.write_str(tr!("not a .nano package", "no es un paquete .nano")),
            Bad::Manifest => f.write_str(tr!("invalid manifest", "manifiesto no válido")),
            Bad::Damaged => f.write_str(tr!("damaged package", "paquete dañado")),
            Bad::Path => f.write_str(tr!(
                "a file name leaves the package",
                "un nombre de archivo se sale del paquete"
            )),
            Bad::Abi(v) => write!(
                f,
                "{} {v}",
                tr!("incompatible ABI version", "versión de ABI incompatible")
            ),
            Bad::Runtime(r) => write!(f, "{} {r}", tr!("missing runtime", "falta el runtime")),
            Bad::Missing(m) => write!(f, "{} {m}", tr!("missing module", "falta el módulo")),
            Bad::NoArch => f.write_str(tr!(
                "no program for this machine",
                "no trae programa para esta máquina"
            )),
            Bad::System(v) => write!(f, "{} {v}", tr!("needs Nano OS", "necesita Nano OS")),
            Bad::Permission(p) => {
                let text = tr!("unknown permission", "permiso desconocido");
                write!(f, "{text} {p}")
            }
            Bad::Program(reason) => write!(f, "{reason}"),
        }
    }
}

#[derive(Debug)]
pub struct Package<'a> {
    pub id: &'a str,
    pub version: Version,
    pub abi: u32,
    pub runtime: &'a str,
    pub requires: Vec<&'a str>,
    pub permissions: Vec<&'a str>,
    /// Las claves opcionales, en el orden en que vienen.
    pub extra: Vec<(&'a str, &'a str)>,
    pub programs: Vec<(&'a str, &'a [u8])>,
    pub resources: Vec<(&'a str, &'a [u8])>,
}

/// `nano.calculator`: minúsculas, cifras, `-` y puntos sueltos entre medias.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub fn parse_version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Relativa, con `/`, sin `.`, `..` ni partes vacías.
fn inside(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part.bytes().all(|b| b.is_ascii_graphic() && b != b'\\')
        })
}

/// El SHA-256 en hexadecimal.
pub fn hash(data: &[u8]) -> String {
    hexadecimal(&Sha256::digest(data))
}

fn hexadecimal(sum: &[u8]) -> String {
    let mut text = String::new();
    for byte in sum {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// El manifiesto, sin los ficheros que declara.
struct Manifest<'a> {
    id: &'a str,
    version: Version,
    abi: u32,
    runtime: &'a str,
    requires: Vec<&'a str>,
    permissions: Vec<&'a str>,
    extra: Vec<(&'a str, &'a str)>,
    /// En el orden en que van detrás: si es ejecutable, nombre, bytes y resumen.
    files: Vec<(bool, &'a str, u64, &'a str)>,
}

fn manifest(data: &[u8]) -> Result<Manifest<'_>, Bad> {
    let text = core::str::from_utf8(data).map_err(|_| Bad::Manifest)?;
    let (mut id, mut version, mut abi, mut runtime) = (None, None, None, None);
    let mut requires = Vec::new();
    let mut permissions = Vec::new();
    let mut extra: Vec<(&str, &str)> = Vec::new();
    let mut files: Vec<(bool, &str, u64, &str)> = Vec::new();
    for line in text.lines() {
        let (key, value) = line.split_once('=').ok_or(Bad::Manifest)?;
        match key {
            "id" if id.is_none() && valid_id(value) => id = Some(value),
            "version" if version.is_none() => {
                version = Some(parse_version(value).ok_or(Bad::Manifest)?);
            }
            "abi" if abi.is_none() => abi = Some(value.parse().map_err(|_| Bad::Manifest)?),
            "runtime" if runtime.is_none() => runtime = Some(value),
            "requires" => requires.extend(value.split_whitespace()),
            "permissions" => permissions.extend(value.split_whitespace()),
            _ if EXTRA.contains(&key) && extra.iter().all(|(k, _)| *k != key) => {
                extra.push((key, value));
            }
            "exec" | "res" => {
                let mut words = value.split(' ');
                let (Some(name), Some(size), Some(sum), None) =
                    (words.next(), words.next(), words.next(), words.next())
                else {
                    return Err(Bad::Manifest);
                };
                if !inside(name) {
                    return Err(Bad::Path);
                }
                let size = size.parse().map_err(|_| Bad::Manifest)?;
                let exec = key == "exec";
                if files.iter().any(|f| f.0 == exec && f.1 == name) {
                    return Err(Bad::Manifest);
                }
                files.push((exec, name, size, sum));
            }
            _ => return Err(Bad::Manifest),
        }
    }
    Ok(Manifest {
        id: id.ok_or(Bad::Manifest)?,
        version: version.ok_or(Bad::Manifest)?,
        abi: abi.ok_or(Bad::Manifest)?,
        runtime: runtime.ok_or(Bad::Manifest)?,
        requires,
        permissions,
        extra,
        files,
    })
}

/// Lee el paquete entero y comprueba su forma y sus resúmenes.
pub fn parse(data: &[u8]) -> Result<Package<'_>, Bad> {
    let rest = data.strip_prefix(MAGIC).ok_or(Bad::Format)?;
    let (length, rest) = rest.split_first_chunk().ok_or(Bad::Format)?;
    let length = u32::from_le_bytes(*length) as usize;
    let (text, mut payload) = rest.split_at_checked(length).ok_or(Bad::Format)?;
    let found = manifest(text)?;
    let (mut programs, mut resources) = (Vec::new(), Vec::new());
    for (exec, name, size, sum) in found.files {
        let size = usize::try_from(size).map_err(|_| Bad::Format)?;
        let (file, after) = payload.split_at_checked(size).ok_or(Bad::Format)?;
        payload = after;
        if hash(file) != sum {
            return Err(Bad::Damaged);
        }
        match exec {
            true => programs.push((name, file)),
            false => resources.push((name, file)),
        }
    }
    let sealed = payload.len() == SEAL_BYTES && seal_of(payload).is_some();
    if !payload.is_empty() && !sealed {
        return Err(Bad::Format);
    }
    Ok(Package {
        id: found.id,
        version: found.version,
        abi: found.abi,
        runtime: found.runtime,
        requires: found.requires,
        permissions: found.permissions,
        extra: found.extra,
        programs,
        resources,
    })
}

/// Lo que se sabe de un paquete leído por trozos.
pub struct Scanned {
    pub id: String,
    pub version: Version,
    pub permissions: Vec<String>,
    /// Dónde está el ejecutable pedido dentro del paquete y cuánto mide;
    /// ceros si solo se miró el manifiesto.
    pub program: (u64, u64),
    /// Su resumen, ya comprobado.
    pub program_sum: [u8; 32],
    /// Lo firmado y su firma, si la lleva. Solo cuando se comprobó entero.
    pub seal: Option<(Vec<u8>, [u8; 64])>,
}

/// Lo que se lee de cada vez y lo más que puede medir un manifiesto.
const PIECE: usize = 1 << 20;

/// Lo que se mira del ejecutable para comprobar sus cabeceras.
const HEAD: u64 = 64 * 1024;

/// Como [`parse`], sin tener el paquete en memoria: `read(desde, cuántos)` da
/// los trozos de un archivo de `size` bytes. Con `wanted` comprueba todos los
/// resúmenes y el ejecutable de esa arquitectura; sin él, solo la forma.
pub fn scan<E: From<Bad>>(
    size: u64,
    wanted: Option<(&str, u16)>,
    read: &mut dyn FnMut(u64, usize) -> Result<Vec<u8>, E>,
) -> Result<Scanned, E> {
    let start = read(0, 12)?;
    let rest = start.strip_prefix(MAGIC).ok_or(Bad::Format)?;
    let length = u32::from_le_bytes(*rest.first_chunk().ok_or(Bad::Format)?) as usize;
    if length > PIECE {
        return Err(Bad::Manifest.into());
    }
    let text = read(12, length)?;
    if text.len() != length {
        return Err(Bad::Format.into());
    }
    let found = manifest(&text)?;
    let mut at = 12 + length as u64;
    let total = found
        .files
        .iter()
        .try_fold(at, |sum, f| sum.checked_add(f.2));
    let sealed = total.and_then(|t| t.checked_add(SEAL_BYTES as u64)) == Some(size);
    if total != Some(size) && !sealed {
        return Err(Bad::Format.into());
    }
    let mut program = None;
    let mut seal = None;
    let mut program_sum = [0; 32];
    if let Some((arch, machine)) = wanted {
        if sealed {
            let tail = read(size - SEAL_BYTES as u64, SEAL_BYTES)?;
            let message = package_message(&start, &text);
            seal = seal_of(&tail).map(|&signature| (message, signature));
        }
        supported(
            found.abi,
            found.runtime,
            &found.requires,
            &found.permissions,
            found.extra.iter().find(|e| e.0 == "min_os").map(|e| e.1),
        )?;
        for &(exec, name, size, sum) in &found.files {
            if exec && name == arch {
                program = Some((at, size));
            }
            let mut digest = Sha256::new();
            let end = at + size;
            while at < end {
                let part = read(at, (end - at).min(PIECE as u64) as usize)?;
                if part.is_empty() {
                    return Err(Bad::Format.into());
                }
                digest.update(&part);
                at += part.len() as u64;
            }
            let digest: [u8; 32] = digest.finalize().into();
            if exec && name == arch {
                program_sum = digest;
            }
            if hexadecimal(&digest) != sum {
                return Err(Bad::Damaged.into());
            }
        }
        let (from, length) = program.ok_or(Bad::NoArch)?;
        let head = read(from, length.min(HEAD) as usize)?;
        exec::check_head(&head, length, machine, &mut |at, size| {
            read(from + at, size).ok()
        })
        .map_err(Bad::Program)?;
    }
    Ok(Scanned {
        id: found.id.into(),
        version: found.version,
        permissions: found.permissions.iter().map(|&p| p.into()).collect(),
        program: program.unwrap_or_default(),
        program_sum,
        seal,
    })
}

/// Si este sistema puede con lo que pide el paquete.
fn supported(
    abi: u32,
    runtime: &str,
    requires: &[&str],
    permissions: &[&str],
    min_os: Option<&str>,
) -> Result<(), Bad> {
    if !(APP_ABI_MIN..=APP_ABI).contains(&abi) {
        return Err(Bad::Abi(abi));
    }
    if runtime != "native" {
        return Err(Bad::Runtime(runtime.into()));
    }
    if let Some(missing) = requires.iter().find(|r| !PROVIDED.contains(r)) {
        return Err(Bad::Missing((*missing).into()));
    }
    let unknown = |p: &&&str| !PERMISSIONS.contains(p);
    if let Some(permission) = permissions.iter().find(unknown) {
        return Err(Bad::Permission((*permission).into()));
    }
    if let Some(wanted) = min_os
        && parse_version(wanted) > parse_version(OS_VERSION)
    {
        return Err(Bad::System(wanted.into()));
    }
    Ok(())
}

impl<'a> Package<'a> {
    /// El valor de una clave opcional.
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.extra.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    /// El ejecutable para `arch`, si el paquete puede funcionar en ella.
    pub fn program(&self, (arch, machine): (&str, u16)) -> Result<&'a [u8], Bad> {
        supported(
            self.abi,
            self.runtime,
            &self.requires,
            &self.permissions,
            self.get("min_os"),
        )?;
        let found = self.programs.iter().find(|(name, _)| *name == arch);
        let (_, program) = found.ok_or(Bad::NoArch)?;
        exec::check(program, machine).map_err(Bad::Program)?;
        Ok(program)
    }
}
/// Compone un paquete. `requires` va separado por espacios; `programs` es
/// (arquitectura, ELF) y `resources`, (ruta, contenido).
pub fn build(
    id: &str,
    version: &str,
    requires: &str,
    programs: &[(&str, &[u8])],
    resources: &[(&str, &[u8])],
) -> Vec<u8> {
    build_with(id, version, requires, &[], programs, resources)
}

/// Como [`build`], con las líneas opcionales (`name`, `permissions`…). Un valor
/// con saltos de línea no pasa [`parse`].
pub fn build_with(
    id: &str,
    version: &str,
    requires: &str,
    extra: &[(&str, &str)],
    programs: &[(&str, &[u8])],
    resources: &[(&str, &[u8])],
) -> Vec<u8> {
    let mut manifest =
        format!("id={id}\nversion={version}\nabi={APP_ABI}\nruntime=native\nrequires={requires}\n");
    for (key, value) in extra {
        let _ = writeln!(manifest, "{key}={value}");
    }
    let files = programs
        .iter()
        .map(|file| ("exec", file))
        .chain(resources.iter().map(|file| ("res", file)));
    let mut payload = Vec::new();
    for (key, (name, data)) in files {
        let _ = writeln!(manifest, "{key}={name} {} {}", data.len(), hash(data));
        payload.extend_from_slice(data);
    }
    let length = (manifest.len() as u32).to_le_bytes();
    [&MAGIC[..], &length, manifest.as_bytes(), &payload].concat()
}
