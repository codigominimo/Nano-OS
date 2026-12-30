//! `nano install|list|remove`: las aplicaciones instaladas en un volumen.
//!
//! Instalada, una aplicación es el archivo `/N/nano/apps/<id>_<versión>.nano`:
//! ese archivo es su registro y lo único que el gestor escribe o borra. Sus datos
//! van aparte, en `/N/home/user/.local/share/<id>/`, y no se tocan al quitarla.

use crate::apkg::{self, Bad, Version};
use crate::audit::{self, Kind};
use crate::files::{Failure, Files};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;
use sha2::{Digest, Sha256};

pub struct Installed {
    pub id: String,
    pub version: Version,
    pub path: String,
    volume: usize,
}

fn shown((major, minor, patch): Version) -> String {
    format!("{major}.{minor}.{patch}")
}

/// Las aplicaciones de todos los volúmenes, por identificador y versión. Solo
/// cuentan los archivos cuyo nombre coincide con lo que llevan dentro.
pub fn installed(files: &mut Files) -> Vec<Installed> {
    let mut found = Vec::new();
    for volume in 0..files.volume_count() {
        let folder = format!("/{volume}/nano/apps");
        for name in files.names(&folder).unwrap_or_default() {
            let Some((id, version)) = name
                .strip_suffix(".nano")
                .and_then(|stem| stem.split_once('_'))
                .and_then(|(id, v)| Some((id, apkg::parse_version(v)?)))
            else {
                continue;
            };
            let path = format!("{folder}/{name}");
            // Solo la forma: los resúmenes se comprueban al usarlo.
            let holds = scan(files, &path, None).is_ok_and(|p| p.id == id && p.version == version);
            if holds {
                found.push(Installed {
                    id: id.into(),
                    version,
                    path,
                    volume,
                });
            }
        }
    }
    found.sort_by(|a, b| (&a.id, a.version).cmp(&(&b.id, b.version)));
    found
}

pub(crate) enum Problem {
    Package(Bad),
    Disk(Failure),
    Already(Version),
    Older(Version),
    /// Hay un archivo con ese nombre que no es de la aplicación.
    Foreign(String),
    NoVolume,
    NotInstalled,
    /// Sin firma, o no es de la clave del sistema.
    Unsigned,
}

impl From<Bad> for Problem {
    fn from(bad: Bad) -> Self {
        Problem::Package(bad)
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Problem::Disk(failure)
    }
}

impl core::fmt::Display for Problem {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Problem::Package(bad) => write!(f, "{bad}"),
            Problem::Unsigned => {
                f.write_str(tr!("bad or missing signature", "firma ausente o no válida"))
            }
            Problem::Disk(failure) => f.write_str(failure.explain()),
            Problem::Already(v) => write!(
                f,
                "{} {}",
                tr!("already installed, version", "ya instalada, versión"),
                shown(*v)
            ),
            Problem::Older(v) => write!(
                f,
                "{} {}; {}",
                tr!("installed version is newer:", "hay una versión más nueva:"),
                shown(*v),
                tr!("remove it first", "quítala antes")
            ),
            Problem::Foreign(path) => {
                write!(f, "{path}: {}", tr!("file exists", "el archivo ya existe"))
            }
            Problem::NoVolume => f.write_str(tr!(
                "no FAT32 volume to install to",
                "no hay un volumen FAT32 donde instalar"
            )),
            Problem::NotInstalled => f.write_str(tr!("not installed", "no está instalada")),
        }
    }
}

/// Lee el paquete `path` por trozos; con `wanted`, comprobándolo entero.
pub(crate) fn scan(
    files: &mut Files,
    path: &str,
    wanted: Option<(&str, u16)>,
) -> Result<apkg::Scanned, Problem> {
    let (_, size) = files.stat(path)?;
    let found: apkg::Scanned = apkg::scan(size, wanted, &mut |from, length| {
        Ok::<_, Problem>(files.part(path, from, length)?)
    })?;
    if wanted.is_some()
        && let Some(verify) = files.verify
        && !found.seal.as_ref().is_some_and(|(m, s)| verify(m, s))
    {
        audit::record(Kind::Unsigned);
        return Err(Problem::Unsigned);
    }
    Ok(found)
}

/// Cuántos bytes del principio están firmados y su resumen.
pub(crate) type Signed = Option<(u64, [u8; 32])>;

/// Lo firmado de un ejecutable suelto, `None` si no se exige firma. `Err` si
/// la firma falta, no vale o no se puede leer.
pub(crate) fn trusted(files: &mut Files, path: &str, size: u64) -> Result<Signed, Problem> {
    let Some(verify) = files.verify else {
        return Ok(None);
    };
    let body = size.saturating_sub(apkg::SEAL_BYTES as u64);
    let tail = files.part(path, body, apkg::SEAL_BYTES)?;
    let mut digest = Sha256::new();
    let mut at = 0;
    while at < body {
        let part = files.part(path, at, (body - at).min(PIECE as u64) as usize)?;
        if part.is_empty() {
            break;
        }
        digest.update(&part);
        at += part.len() as u64;
    }
    let digest: [u8; 32] = digest.finalize().into();
    let message = apkg::binary_message(&digest);
    if !apkg::seal_of(&tail).is_some_and(|signature| verify(&message, signature)) {
        audit::record(Kind::Unsigned);
        return Err(Problem::Unsigned);
    }
    Ok(Some((body, digest)))
}

/// Si `target` es el principio de `source`: una copia que se quedó a medias.
fn leftover(files: &mut Files, source: &str, target: &str) -> Result<bool, Failure> {
    let mut offset = 0;
    loop {
        let part = files.part(target, offset, PIECE)?;
        if part.is_empty() {
            return Ok(true);
        }
        if files.part(source, offset, part.len())? != part {
            return Ok(false);
        }
        offset += part.len() as u64;
    }
}

/// Copia el paquete por trozos y lo relee.
fn keep(files: &mut Files, source: &str, target: &str) -> Result<(), Failure> {
    crate::commands::copy_file(files, source, target)?;
    let same = files.stat(source)?.1 == files.stat(target)?.1 && leftover(files, source, target)?;
    match same {
        true => Ok(()),
        false => Err(Failure::damaged()),
    }
}

const PIECE: usize = 1 << 20;

fn folders(files: &mut Files, volume: usize, path: &str) -> Result<(), Failure> {
    let mut at = format!("/{volume}");
    for part in path.split('/') {
        at = format!("{at}/{part}");
        if files.names(&at).is_err() {
            files.mkdir(&at)?;
        }
    }
    Ok(())
}

fn install(files: &mut Files, source: &str) -> Result<(String, Version), Problem> {
    let package = scan(files, source, Some(apkg::THIS))?;
    let (id, version) = (package.id, package.version);
    let mut before: Vec<Installed> = installed(files);
    before.retain(|a| a.id == id);
    if let Some(newest) = before.last() {
        if newest.version == version {
            return Err(Problem::Already(version));
        }
        if newest.version > version {
            return Err(Problem::Older(newest.version));
        }
    }
    // Donde ya está; si no, donde haya otras; si no, el primer FAT32.
    let count = files.volume_count();
    let volume = before
        .last()
        .map(|a| a.volume)
        .or_else(|| (0..count).find(|n| files.names(&format!("/{n}/nano/apps")).is_ok()))
        .or_else(|| (0..count).find(|&n| files.holds_system(n)))
        .ok_or(Problem::NoVolume)?;
    folders(files, volume, "nano/apps")?;
    let kept = format!("home/{}/.local/share/{id}", files.user);
    folders(files, volume, &kept)?;
    let target = format!("/{volume}/nano/apps/{id}_{}.nano", shown(version));
    // Sin registro y con el principio del paquete: una copia interrumpida.
    if files.stat(&target).is_ok() {
        if !leftover(files, source, &target)? {
            return Err(Problem::Foreign(target));
        }
        files.remove(&target)?;
    }
    if let Err(failure) = keep(files, source, &target) {
        let _ = files.remove(&target);
        return Err(failure.into());
    }
    // La nueva ya está: las anteriores sobran.
    for old in before {
        files.remove(&old.path)?;
    }
    Ok((id, version))
}

/// Los permisos que pide el paquete `source`, explicados. Vacío también si no
/// se puede leer: de eso avisa la instalación.
pub(crate) fn requested(files: &mut Files, source: &str) -> Vec<String> {
    let Ok(package) = scan(files, source, None) else {
        return Vec::new();
    };
    let explain = |name: &str| match name {
        apkg::FILES_READ => tr!("read your files", "leer tus archivos"),
        apkg::FILES_WRITE => tr!(
            "create, change and delete your files",
            "crear, cambiar y borrar tus archivos"
        ),
        apkg::DISPLAY => tr!(
            "use the whole screen, keyboard and mouse",
            "usar toda la pantalla, el teclado y el ratón"
        ),
        _ => "?",
    };
    package
        .permissions
        .iter()
        .map(|p| format!("{p}: {}", explain(p)))
        .collect()
}

/// Enseña lo que pide `source`; `false` si no pide nada.
pub(crate) fn warn(files: &mut Files, source: &str, out: &mut dyn Write) -> bool {
    let requested = requested(files, source);
    if !requested.is_empty() {
        let text = tr!("asks for permission to:", "pide permiso para:");
        let _ = writeln!(out, "{source} {text}");
        for permission in &requested {
            let _ = writeln!(out, "  {permission}");
        }
    }
    !requested.is_empty()
}

pub(crate) fn not_installed(out: &mut dyn Write) {
    let text = tr!("nothing was installed", "no se ha instalado nada");
    let _ = writeln!(out, "nano install: {text}");
}

fn remove(files: &mut Files, id: &str) -> Result<(), Problem> {
    let mut found = installed(files);
    found.retain(|a| a.id == id);
    if found.is_empty() {
        return Err(Problem::NotInstalled);
    }
    for app in found {
        files.remove(&app.path)?;
    }
    Ok(())
}

/// `rest` es lo escrito tras `nano`. `nano run` no llega aquí.
pub fn command(files: &mut Files, rest: &str, out: &mut dyn Write) {
    let mut words: Vec<&str> = rest.split_whitespace().collect();
    // `-y` es el permiso dado de antemano, donde no se puede preguntar.
    let accepted = words.first() == Some(&"install") && words.get(1) == Some(&"-y");
    if accepted {
        words.remove(1);
    }
    let mut words = words.into_iter();
    match (words.next(), words.next(), words.next()) {
        (Some("install"), Some(source), None) => {
            if !accepted && warn(files, source, out) {
                let text = tr!("to accept, use", "para aceptarlo, usa");
                let _ = writeln!(out, "{text}: nano install -y {source}");
                not_installed(out);
                return;
            }
            match install(files, source) {
                Ok((id, version)) => {
                    let text = tr!("installed", "instalada");
                    let _ = writeln!(out, "{id} {}: {text}", shown(version));
                }
                Err(problem) => {
                    let _ = writeln!(out, "nano install: {problem}");
                }
            }
        }
        (Some("list"), None, None) => {
            let apps = installed(files);
            for (index, app) in apps.iter().enumerate() {
                // Si un corte dejó dos, vale la más nueva.
                if apps.get(index + 1).is_none_or(|next| next.id != app.id) {
                    let _ = writeln!(out, "{} {}", app.id, shown(app.version));
                }
            }
        }
        (Some("remove"), Some(id), None) => match remove(files, id) {
            Ok(()) => {
                let text = tr!(
                    "removed; its data is kept",
                    "quitada; sus datos se conservan"
                );
                let _ = writeln!(out, "{id}: {text}");
            }
            Err(problem) => {
                let _ = writeln!(out, "nano remove: {problem}");
            }
        },
        _ => {
            let _ = writeln!(
                out,
                "nano install [-y] <file.nano> | list | run <id> [args] | remove <id>"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::program;
    use crate::fat32::tests::{Ram, format};
    use crate::install::{Disk, DiskError};
    use alloc::boxed::Box;
    use alloc::rc::Rc;
    use core::cell::{Cell, RefCell};
    use nano_abi::APP_ABI;

    fn package(version: &str) -> Vec<u8> {
        let binary = program(apkg::THIS.1, APP_ABI);
        apkg::build(
            "nano.demo",
            version,
            "console",
            &[(apkg::THIS.0, &binary)],
            &[("doc/help.txt", version.as_bytes())],
        )
    }

    /// Un disco que comparte su contenido y deja de escribir tras `left` veces.
    #[derive(Clone)]
    struct Shared(Rc<RefCell<Ram>>, Rc<Cell<usize>>);

    impl Disk for Shared {
        fn sectors(&self) -> u64 {
            self.0.borrow().sectors()
        }
        fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
            self.0.borrow_mut().read(sector, data)
        }
        fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
            self.1.set(self.1.get().checked_sub(1).ok_or(DiskError)?);
            self.0.borrow_mut().write(sector, data)
        }
    }

    /// Un disco con las dos versiones copiadas en la raíz.
    fn disk() -> Shared {
        let ram = Rc::new(RefCell::new(format(0)));
        let disk = Shared(ram, Rc::new(Cell::new(usize::MAX)));
        let mut files = open(&disk);
        files.save("/0/v1.nano", &package("1.0.0")).unwrap();
        files.save("/0/v2.nano", &package("2.0.0")).unwrap();
        disk
    }

    fn open(disk: &Shared) -> Files {
        Files::new(alloc::vec![Box::new(disk.clone())])
    }

    fn run(files: &mut Files, line: &str) -> String {
        let mut out = String::new();
        files.run(line.as_bytes(), &mut out);
        out
    }

    #[test]
    fn installs_upgrades_and_removes() {
        let disk = disk();
        let mut files = open(&disk);
        assert!(run(&mut files, "nano install /0/v1.nano").contains("installed"));
        // Como tras reiniciar: todo sale del disco.
        let mut files = open(&disk);
        assert_eq!(run(&mut files, "nano list"), "nano.demo 1.0.0\n");
        assert!(run(&mut files, "nano install /0/v1.nano").contains("already"));
        assert!(run(&mut files, "nano install /0/v2.nano").contains("installed"));
        assert_eq!(run(&mut files, "nano list"), "nano.demo 2.0.0\n");
        assert!(run(&mut files, "nano install /0/v1.nano").contains("newer"));
        files
            .save("/0/home/user/.local/share/nano.demo/note", b"mine")
            .unwrap();
        assert!(run(&mut files, "nano remove nano.demo").contains("kept"));
        assert_eq!(run(&mut files, "nano list"), "");
        assert_eq!(
            run(&mut files, "cat /0/home/user/.local/share/nano.demo/note"),
            "mine"
        );
        assert!(run(&mut files, "nano remove nano.demo").contains("not installed"));
    }

    #[test]
    fn keeps_other_files_and_rejects_bad_packages() {
        let disk = disk();
        let mut files = open(&disk);
        run(&mut files, "mkdir /0/nano");
        run(&mut files, "mkdir /0/nano/apps");
        let target = "/0/nano/apps/nano.demo_1.0.0.nano";
        files.save(target, b"not a package").unwrap();
        assert!(run(&mut files, "nano install /0/v1.nano").contains("exists"));
        assert!(run(&mut files, "nano remove nano.demo").contains("not installed"));
        assert_eq!(files.whole(target).unwrap(), b"not a package");

        let good = package("3.0.0");
        let reason = |data: &[u8]| apkg::parse(data).and_then(|p| p.program(apkg::THIS)).err();
        assert_eq!(reason(&good), None);
        assert_eq!(reason(b"text"), Some(Bad::Format));
        assert_eq!(reason(&good[..good.len() - 1]), Some(Bad::Format));
        let mut altered = good.clone();
        *altered.last_mut().unwrap() ^= 1;
        assert_eq!(reason(&altered), Some(Bad::Damaged));
        let binary = program(apkg::THIS.1, APP_ABI);
        let with = |requires: &str, arch: &str, resource: &str| {
            let data = apkg::build(
                "nano.demo",
                "1.0.0",
                requires,
                &[(arch, &binary)],
                &[(resource, b"x")],
            );
            reason(&data)
        };
        let here = apkg::THIS.0;
        assert_eq!(with("java", here, "a"), Some(Bad::Missing("java".into())));
        assert_eq!(with("", "mips", "a"), Some(Bad::NoArch));
        assert_eq!(with("", here, "../a"), Some(Bad::Path));
        assert_eq!(with("", here, "/a"), Some(Bad::Path));
        let id = apkg::build("../x", "1.0.0", "", &[(here, &binary)], &[]);
        assert_eq!(reason(&id), Some(Bad::Manifest));
    }

    #[test]
    fn installs_a_big_package_piece_by_piece() {
        let mut ram = Ram(alloc::vec![0; 16 << 20]);
        crate::exfat::create(&mut ram, 0, 32 << 10).unwrap();
        let mut files = Files::new(alloc::vec![Box::new(ram)]);
        let binary = program(apkg::THIS.1, APP_ABI);
        let data = apkg::build(
            "nano.big",
            "1.0.0",
            "console",
            &[(apkg::THIS.0, &binary)],
            &[("data.bin", &alloc::vec![7; 3 * PIECE + 5])],
        );
        files.save("/0/big.nano", &data).unwrap();
        run(&mut files, "mkdir -p /0/nano/apps");
        // Lo que deja un apagón a media copia no estorba.
        let target = "/0/nano/apps/nano.big_1.0.0.nano";
        files.save(target, &data[..PIECE + 100]).unwrap();
        assert!(run(&mut files, "nano list").is_empty());
        assert!(run(&mut files, "nano install /0/big.nano").contains("installed"));
        assert_eq!(files.whole(target).unwrap(), data);
        let found = scan(&mut files, target, Some(apkg::THIS)).ok().unwrap();
        let (from, length) = found.program;
        assert_eq!(data[from as usize..][..length as usize], binary[..]);

        let mut damaged = data.clone();
        *damaged.last_mut().unwrap() ^= 1;
        files.save("/0/bad.nano", &damaged).unwrap();
        assert!(run(&mut files, "nano install /0/bad.nano").contains("damaged"));
    }

    #[test]
    fn a_failed_install_leaves_one_whole_version() {
        for writes in 0..200 {
            let disk = disk();
            let mut files = open(&disk);
            run(&mut files, "nano install /0/v1.nano");
            disk.1.set(writes);
            let out = run(&mut files, "nano install /0/v2.nano");
            disk.1.set(usize::MAX);
            let mut files = open(&disk);
            let listed = run(&mut files, "nano list");
            assert!(
                ["nano.demo 1.0.0\n", "nano.demo 2.0.0\n"].contains(&listed.as_str()),
                "writes={writes}: {listed}"
            );
            if out.contains(": installed") {
                assert_eq!(listed, "nano.demo 2.0.0\n");
                return;
            }
        }
        panic!("la instalación no llegó a completarse");
    }
}
