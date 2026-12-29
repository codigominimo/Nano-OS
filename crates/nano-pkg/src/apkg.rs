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
/// Lo que ofrece el sistema a una aplicación; `requires` no puede pedir más.
pub const PROVIDED: &[&str] = &["console", "files"];
/// Lo que puede declarar `permissions`; el kernel niega lo que no se declare.
pub const FILES_READ: &str = "files.read";
pub const FILES_WRITE: &str = "files.write";
pub const PERMISSIONS: &[&str] = &[FILES_READ, FILES_WRITE];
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
    let mut text = String::new();
    for byte in Sha256::digest(data) {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Lee el paquete entero y comprueba su forma y sus resúmenes.
pub fn parse(data: &[u8]) -> Result<Package<'_>, Bad> {
    let rest = data.strip_prefix(MAGIC).ok_or(Bad::Format)?;
    let (length, rest) = rest.split_first_chunk().ok_or(Bad::Format)?;
    let length = u32::from_le_bytes(*length) as usize;
    let (manifest, mut payload) = rest.split_at_checked(length).ok_or(Bad::Format)?;
    let manifest = core::str::from_utf8(manifest).map_err(|_| Bad::Manifest)?;
    let (mut id, mut version, mut abi, mut runtime) = (None, None, None, None);
    let mut requires = Vec::new();
    let mut permissions = Vec::new();
    let mut extra: Vec<(&str, &str)> = Vec::new();
    let (mut programs, mut resources) = (Vec::new(), Vec::new());
    for line in manifest.lines() {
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
                let size: usize = size.parse().map_err(|_| Bad::Manifest)?;
                let (file, after) = payload.split_at_checked(size).ok_or(Bad::Format)?;
                payload = after;
                if hash(file) != sum {
                    return Err(Bad::Damaged);
                }
                let list: &mut Vec<(&str, &[u8])> = match key {
                    "exec" => &mut programs,
                    _ => &mut resources,
                };
                if list.iter().any(|(other, _)| *other == name) {
                    return Err(Bad::Manifest);
                }
                list.push((name, file));
            }
            _ => return Err(Bad::Manifest),
        }
    }
    if !payload.is_empty() {
        return Err(Bad::Format);
    }
    Ok(Package {
        id: id.ok_or(Bad::Manifest)?,
        version: version.ok_or(Bad::Manifest)?,
        abi: abi.ok_or(Bad::Manifest)?,
        runtime: runtime.ok_or(Bad::Manifest)?,
        requires,
        permissions,
        extra,
        programs,
        resources,
    })
}

impl<'a> Package<'a> {
    /// El valor de una clave opcional.
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.extra.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    /// El ejecutable para `arch`, si el paquete puede funcionar en ella.
    pub fn program(&self, (arch, machine): (&str, u16)) -> Result<&'a [u8], Bad> {
        if !(APP_ABI_MIN..=APP_ABI).contains(&self.abi) {
            return Err(Bad::Abi(self.abi));
        }
        if self.runtime != "native" {
            return Err(Bad::Runtime(self.runtime.into()));
        }
        if let Some(missing) = self.requires.iter().find(|r| !PROVIDED.contains(r)) {
            return Err(Bad::Missing((*missing).into()));
        }
        let unknown = |p: &&&str| !PERMISSIONS.contains(p);
        if let Some(permission) = self.permissions.iter().find(unknown) {
            return Err(Bad::Permission((*permission).into()));
        }
        if let Some(wanted) = self.get("min_os")
            && parse_version(wanted) > parse_version(OS_VERSION)
        {
            return Err(Bad::System(wanted.into()));
        }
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
