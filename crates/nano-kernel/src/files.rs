//! Las órdenes de archivos de la consola, como en Linux. La raíz `/` contiene
//! los volúmenes FAT32 de todos los discos, numerados: `/0`, `/1`…

use crate::install::Disk;
use crate::{exfat, ext4, fat32, ntfs};
use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;

/// Lo más que enseña `cat`.
const CAT_BYTES: usize = 4096;

pub struct Files {
    disks: Vec<Box<dyn Disk>>,
    /// Carpeta actual, sin la barra final; vacía es la raíz.
    current: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Disk,
    Corrupt,
    NotFound,
    BadName,
    Full,
    IsDirectory,
    Exists,
    ReadOnly,
    Unsupported,
}

impl From<fat32::Error> for Error {
    fn from(error: fat32::Error) -> Self {
        match error {
            fat32::Error::Disk => Error::Disk,
            fat32::Error::Corrupt => Error::Corrupt,
            fat32::Error::NotFound => Error::NotFound,
            fat32::Error::BadName => Error::BadName,
            fat32::Error::Full => Error::Full,
            fat32::Error::IsDirectory => Error::IsDirectory,
            fat32::Error::Exists => Error::Exists,
        }
    }
}

impl From<ext4::Error> for Error {
    fn from(error: ext4::Error) -> Self {
        match error {
            ext4::Error::Disk => Error::Disk,
            ext4::Error::Corrupt => Error::Corrupt,
            ext4::Error::NotFound => Error::NotFound,
            ext4::Error::BadName => Error::BadName,
            ext4::Error::Full => Error::Full,
            ext4::Error::IsDirectory => Error::IsDirectory,
            ext4::Error::ReadOnly => Error::ReadOnly,
        }
    }
}

impl From<ntfs::Error> for Error {
    fn from(error: ntfs::Error) -> Self {
        match error {
            ntfs::Error::Disk => Error::Disk,
            ntfs::Error::Corrupt => Error::Corrupt,
            ntfs::Error::NotFound => Error::NotFound,
            ntfs::Error::Full => Error::Full,
            ntfs::Error::IsDirectory => Error::IsDirectory,
            ntfs::Error::ReadOnly => Error::ReadOnly,
            ntfs::Error::Unsupported => Error::Unsupported,
        }
    }
}

impl From<exfat::Error> for Error {
    fn from(error: exfat::Error) -> Self {
        match error {
            exfat::Error::Disk => Error::Disk,
            exfat::Error::Corrupt => Error::Corrupt,
            exfat::Error::NotFound => Error::NotFound,
            exfat::Error::BadName => Error::BadName,
            exfat::Error::Full => Error::Full,
            exfat::Error::IsDirectory => Error::IsDirectory,
            exfat::Error::ReadOnly => Error::ReadOnly,
        }
    }
}

/// Un volumen de cualquiera de los formatos.
#[derive(Clone, Copy)]
enum Volume {
    Fat(fat32::Volume),
    Ext(ext4::Volume),
    Exfat(exfat::Volume),
    Ntfs(ntfs::Volume),
}

pub(crate) struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: u64,
}

impl Volume {
    fn kind(&self) -> &'static str {
        match self {
            Volume::Fat(_) => "FAT32",
            Volume::Ext(v) => v.kind(),
            Volume::Exfat(_) => "exFAT",
            Volume::Ntfs(_) => "NTFS",
        }
    }

    fn bytes(&self) -> u64 {
        match self {
            Volume::Fat(v) => v.bytes(),
            Volume::Ext(v) => v.bytes(),
            Volume::Exfat(v) => v.bytes(),
            Volume::Ntfs(v) => v.bytes(),
        }
    }

    fn list(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Vec<Entry>, Error> {
        Ok(match self {
            Volume::Fat(v) => {
                let entries = v.list(disk, path)?.into_iter();
                entries
                    .map(|e| Entry {
                        name: e.long.unwrap_or_else(|| name(&e.name)),
                        directory: e.directory,
                        size: u64::from(e.size),
                    })
                    .collect()
            }
            Volume::Ext(v) => {
                let entries = v.list(disk, path)?.into_iter();
                entries
                    .map(|e| Entry {
                        name: e.name,
                        directory: e.directory,
                        size: e.size,
                    })
                    .collect()
            }
            Volume::Exfat(v) => {
                let entries = v.list(disk, path)?.into_iter();
                entries
                    .map(|e| Entry {
                        name: e.name,
                        directory: e.directory,
                        size: e.size,
                    })
                    .collect()
            }
            Volume::Ntfs(v) => {
                let entries = v.list(disk, path)?.into_iter();
                entries
                    .map(|e| Entry {
                        name: e.name,
                        directory: e.directory,
                        size: e.size,
                    })
                    .collect()
            }
        })
    }

    fn read(
        &self,
        disk: &mut dyn Disk,
        path: &[u8],
        limit: usize,
    ) -> Result<(Vec<u8>, u64), Error> {
        Ok(match self {
            Volume::Fat(v) => {
                let (data, size) = v.read(disk, path, limit)?;
                (data, u64::from(size))
            }
            Volume::Ext(v) => v.read(disk, path, limit)?,
            Volume::Exfat(v) => v.read(disk, path, limit)?,
            Volume::Ntfs(v) => v.read(disk, path, limit)?,
        })
    }

    fn write(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.write(disk, path, data)?),
            Volume::Ext(v) => Ok(v.write(disk, path, data)?),
            Volume::Exfat(v) => Ok(v.write(disk, path, data)?),
            Volume::Ntfs(v) => Ok(v.write(disk, path, data)?),
        }
    }

    fn remove(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.remove(disk, path)?),
            Volume::Ext(v) => Ok(v.remove(disk, path)?),
            Volume::Exfat(v) => Ok(v.remove(disk, path)?),
            Volume::Ntfs(v) => Ok(v.remove(disk, path)?),
        }
    }

    /// Solo FAT32 crea carpetas por ahora.
    fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.mkdir(disk, path)?),
            _ => Err(Error::Unsupported),
        }
    }

    /// Si dos rutas son el mismo archivo: FAT no distingue mayúsculas.
    fn same(&self, a: &str, b: &str) -> bool {
        match self {
            Volume::Fat(_) | Volume::Exfat(_) | Volume::Ntfs(_) => a.eq_ignore_ascii_case(b),
            Volume::Ext(_) => a == b,
        }
    }
}

/// Dónde puede empezar un volumen: el disco entero y sus particiones MBR o GPT.
pub(crate) fn partitions(disk: &mut dyn Disk) -> Vec<u64> {
    let mut found = alloc::vec![0];
    let mut first = [0; 512];
    if disk.read(0, &mut first).is_err() || first[510..] != [0x55, 0xAA] {
        return found;
    }
    let long = |data: &[u8], at: usize| {
        u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
    };
    let (entries, _) = first[446..510].as_chunks::<16>();
    if entries.iter().any(|e| e[4] == 0xEE) {
        let mut header = [0; 512];
        if disk.read(1, &mut header).is_err()
            || &header[..8] != b"EFI PART"
            || long(&header, 84) != 128
        {
            return found;
        }
        let table = u64::from(long(&header, 72));
        for index in 0..long(&header, 80).min(128) {
            let mut sector = [0; 512];
            if disk
                .read(table + u64::from(index / 4), &mut sector)
                .is_err()
            {
                break;
            }
            let entry = &sector[(index % 4) as usize * 128..][..128];
            if entry[..16] != [0; 16] {
                found.push(u64::from(long(entry, 32)) | u64::from(long(entry, 36)) << 32);
            }
        }
    } else {
        let used = entries.iter().filter(|e| e[4] != 0);
        found.extend(used.map(|e| u64::from(long(e, 8))).filter(|&at| at != 0));
    }
    found
}

#[derive(Debug)]
pub(crate) enum Failure {
    Fs(Error),
    ReadOnlyRoot,
    TooBig,
}

impl Failure {
    pub(crate) fn damaged() -> Self {
        Failure::Fs(Error::Corrupt)
    }

    pub(crate) fn explain(&self) -> &'static str {
        explain(self)
    }
}

impl<E: Into<Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Failure::Fs(error.into())
    }
}
/// `path` desde `current`, sin `.`, `..` ni barras de más.
fn resolve(current: &str, path: &str) -> String {
    let base = if path.starts_with('/') { "" } else { current };
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.iter().flat_map(|part| ["/", part]).collect()
}

fn explain(failure: &Failure) -> &'static str {
    match failure {
        Failure::ReadOnlyRoot => tr!(
            "read-only: use a volume, such as /0",
            "solo lectura: usa un volumen, como /0"
        ),
        Failure::TooBig => tr!("file too large", "archivo demasiado grande"),
        Failure::Fs(error) => match *error {
            Error::Disk => tr!("input/output error", "error de entrada o salida"),
            Error::Corrupt => tr!("damaged volume", "volumen dañado"),
            Error::NotFound => tr!("no such file or directory", "no existe"),
            Error::BadName => tr!("invalid file name", "nombre no válido"),
            Error::Full => tr!("no space left", "no queda espacio"),
            Error::IsDirectory => tr!("is a directory", "es un directorio"),
            Error::Exists => tr!("already exists", "ya existe"),
            Error::ReadOnly => tr!("read-only file system", "sistema de solo lectura"),
            Error::Unsupported => tr!("not supported yet", "aún no se admite"),
        },
    }
}

fn name(short: &[u8; 11]) -> String {
    let lower = |bytes: &[u8]| -> String {
        let bytes = bytes.trim_ascii_end().iter();
        bytes.map(|&b| char::from(b.to_ascii_lowercase())).collect()
    };
    let (base, extension) = (lower(&short[..8]), lower(&short[8..]));
    match extension.is_empty() {
        true => base,
        false => [&base, ".", &extension].concat(),
    }
}

impl Files {
    pub fn new(disks: Vec<Box<dyn Disk>>) -> Self {
        Files {
            disks,
            current: String::new(),
        }
    }

    /// El archivo de la aplicación `name`: con `/` es una ruta; si no, se
    /// busca en la carpeta `bin` de cada volumen.
    pub fn program(&mut self, name: &str) -> Option<Vec<u8>> {
        let paths: Vec<String> = match name.contains('/') {
            true => alloc::vec![String::from(name)],
            false => (0..self.volumes().len())
                .map(|n| alloc::format!("/{n}/bin/{name}"))
                .collect(),
        };
        paths.iter().find_map(|path| {
            let (disk, volume, inside) = self.locate(path).ok()??;
            let disk = self.disks[disk].as_mut();
            Some(volume.read(disk, inside.as_bytes(), usize::MAX).ok()?.0)
        })
    }

    fn volumes(&mut self) -> Vec<(usize, Volume)> {
        let mut found = Vec::new();
        for (index, disk) in self.disks.iter_mut().enumerate() {
            let disk = disk.as_mut();
            for start in partitions(disk) {
                let volume = fat32::open(disk, start)
                    .map(Volume::Fat)
                    .or_else(|| exfat::open(disk, start).map(Volume::Exfat))
                    .or_else(|| ntfs::open(disk, start).map(Volume::Ntfs))
                    .or_else(|| ext4::open(disk, start).map(Volume::Ext));
                found.extend(volume.map(|volume| (index, volume)));
            }
        }
        found
    }

    /// El disco, el volumen y la ruta dentro de él. `None` es la raíz.
    fn locate(&mut self, path: &str) -> Result<Option<(usize, Volume, String)>, Failure> {
        let full = resolve(&self.current, path);
        let Some(rest) = full.strip_prefix('/') else {
            return Ok(None);
        };
        let (number, inside) = rest.split_once('/').unwrap_or((rest, ""));
        let found = number
            .parse()
            .ok()
            .and_then(|n: usize| self.volumes().get(n).copied());
        let (disk, volume) = found.ok_or(Error::NotFound)?;
        Ok(Some((disk, volume, String::from(inside))))
    }

    /// El contenido entero de un archivo pequeño.
    pub(crate) fn whole(&mut self, path: &str) -> Result<Vec<u8>, Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let (data, size) = volume.read(self.disks[disk].as_mut(), inside.as_bytes(), usize::MAX)?;
        match size > data.len() as u64 {
            true => Err(Failure::TooBig),
            false => Ok(data),
        }
    }

    pub(crate) fn save(&mut self, path: &str, data: &[u8]) -> Result<(), Failure> {
        // En la raíz solo están los volúmenes: no se crea nada.
        if resolve(&self.current, path).matches('/').count() < 2 {
            return Err(Failure::ReadOnlyRoot);
        }
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        Ok(volume.write(self.disks[disk].as_mut(), inside.as_bytes(), data)?)
    }

    pub(crate) fn remove(&mut self, path: &str) -> Result<(), Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        Ok(volume.remove(self.disks[disk].as_mut(), inside.as_bytes())?)
    }

    pub(crate) fn mkdir(&mut self, path: &str) -> Result<(), Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        Ok(volume.mkdir(self.disks[disk].as_mut(), inside.as_bytes())?)
    }

    pub(crate) fn volume_count(&mut self) -> usize {
        self.volumes().len()
    }

    pub(crate) fn is_fat(&mut self, number: usize) -> bool {
        matches!(self.volumes().get(number), Some((_, Volume::Fat(_))))
    }

    /// Los nombres que hay en la carpeta `path`.
    pub(crate) fn names(&mut self, path: &str) -> Result<Vec<String>, Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        let entries = volume.list(self.disks[disk].as_mut(), inside.as_bytes())?;
        Ok(entries.into_iter().map(|e| e.name).collect())
    }

    /// Lo que hay en `path`, que puede ser la raíz.
    pub(crate) fn entries(&mut self, path: &str) -> Result<Vec<Entry>, Failure> {
        let Some((disk, volume, inside)) = self.locate(path)? else {
            let volume = |number| Entry {
                name: alloc::format!("{number}"),
                directory: true,
                size: 0,
            };
            return Ok((0..self.volumes().len()).map(volume).collect());
        };
        Ok(volume.list(self.disks[disk].as_mut(), inside.as_bytes())?)
    }

    /// Si `path` es una carpeta, y su tamaño si es un archivo.
    pub(crate) fn stat(&mut self, path: &str) -> Result<(bool, u64), Failure> {
        let Some((disk, volume, inside)) = self.locate(path)? else {
            return Ok((true, 0));
        };
        if inside.is_empty() {
            return Ok((true, 0));
        }
        let (parent, name) = inside.rsplit_once('/').unwrap_or(("", &inside));
        let entries = volume.list(self.disks[disk].as_mut(), parent.as_bytes())?;
        let found = entries.into_iter().find(|e| volume.same(&e.name, name));
        let entry = found.ok_or(Error::NotFound)?;
        Ok((
            entry.directory,
            if entry.directory { 0 } else { entry.size },
        ))
    }

    fn list(&mut self, path: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let Some((disk, volume, inside)) = self.locate(path)? else {
            for number in 0..self.volumes().len() {
                let _ = writeln!(out, "{number}/");
            }
            return Ok(());
        };
        let disk = self.disks[disk].as_mut();
        for entry in volume.list(disk, inside.as_bytes())? {
            let _ = match entry.directory {
                true => writeln!(out, "{}/", entry.name),
                false => writeln!(out, "{}  {}", entry.name, entry.size),
            };
        }
        Ok(())
    }

    fn change(&mut self, path: &str) -> Result<(), Failure> {
        if let Some((disk, volume, inside)) = self.locate(path)? {
            volume.list(self.disks[disk].as_mut(), inside.as_bytes())?;
        }
        self.current = resolve(&self.current, path);
        Ok(())
    }

    fn cat(&mut self, path: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let disk = self.disks[disk].as_mut();
        let (data, size) = volume.read(disk, inside.as_bytes(), CAT_BYTES)?;
        for &byte in data.iter().filter(|&&b| b != b'\r') {
            let shown = match byte {
                b'\n' | b'\t' | b' '..=b'~' => char::from(byte),
                _ => '.',
            };
            let _ = out.write_char(shown);
        }
        if size > CAT_BYTES as u64 {
            let _ = writeln!(out, "\n... ({size} bytes)");
        }
        Ok(())
    }

    fn copy(&mut self, from: &str, to: &str, then_remove: bool) -> Result<(), Failure> {
        // Copiar sobre sí mismo y luego borrar perdería el archivo.
        let (a, b) = (resolve(&self.current, from), resolve(&self.current, to));
        if self.locate(from)?.is_some_and(|(_, v, _)| v.same(&a, &b)) {
            return Ok(());
        }
        let data = self.whole(from)?;
        self.save(to, &data)?;
        match then_remove {
            true => self.remove(from),
            false => Ok(()),
        }
    }

    fn echo(&mut self, rest: &str, out: &mut dyn Write) -> Result<(), Failure> {
        let Some((text, target)) = rest.split_once('>') else {
            let _ = writeln!(out, "{rest}");
            return Ok(());
        };
        let (append, target) = match target.strip_prefix('>') {
            Some(target) => (true, target),
            None => (false, target),
        };
        let target = target.trim();
        let mut data = match append {
            true => match self.whole(target) {
                Ok(data) => data,
                Err(Failure::Fs(Error::NotFound)) => Vec::new(),
                Err(failure) => return Err(failure),
            },
            false => Vec::new(),
        };
        data.extend_from_slice(text.trim().trim_matches(['"', '\'']).as_bytes());
        data.push(b'\n');
        self.save(target, &data)
    }

    fn df(&mut self, out: &mut dyn Write) {
        let _ = writeln!(
            out,
            "{}",
            tr!("volume  disk  type   size", "volumen disco tipo   tamaño")
        );
        for (number, (disk, volume)) in self.volumes().into_iter().enumerate() {
            let size = volume.bytes() >> 20;
            let kind = volume.kind();
            let _ = writeln!(out, "/{number:<6} {disk:<5} {kind:<6} {size} MiB");
        }
    }

    /// Ejecuta `line`, una de las órdenes de [`crate::shell::parse`].
    pub fn run(&mut self, line: &[u8], out: &mut dyn Write) {
        let line = core::str::from_utf8(line).unwrap_or_default().trim();
        let (order, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let mut words = rest.split_whitespace();
        let (first, second) = (words.next(), words.next());
        let done = match (order, first, second) {
            ("pwd", ..) => {
                let _ = match self.current.is_empty() {
                    true => writeln!(out, "/"),
                    false => writeln!(out, "{}", self.current),
                };
                Ok(())
            }
            ("nano", ..) => {
                crate::manager::command(self, rest, out);
                Ok(())
            }
            ("df" | "lsblk", ..) => {
                self.df(out);
                Ok(())
            }
            ("ls", path, _) => self.list(path.unwrap_or("."), out),
            ("cd", path, _) => self.change(path.unwrap_or("/")),
            ("echo", ..) => self.echo(rest, out),
            ("cat", Some(path), _) => self.cat(path, out),
            ("rm", Some(path), _) => self.remove(path),
            ("mkdir", Some(path), _) => self.mkdir(path),
            ("touch", Some(path), _) => match self.whole(path) {
                Err(Failure::Fs(Error::NotFound)) => self.save(path, b""),
                other => other.map(|_| ()),
            },
            ("cp", Some(from), Some(to)) => self.copy(from, to, false),
            ("mv", Some(from), Some(to)) => self.copy(from, to, true),
            _ => {
                let _ = writeln!(
                    out,
                    "{}: {order}",
                    tr!("missing operand", "falta un argumento")
                );
                Ok(())
            }
        };
        if let Err(failure) = done {
            let _ = writeln!(out, "{order}: {}", explain(&failure));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fat32::tests::format;

    #[test]
    fn runs_the_commands() {
        let mut files = Files::new(alloc::vec![Box::new(format(0))]);
        let mut run = |line: &str| {
            let mut out = String::new();
            files.run(line.as_bytes(), &mut out);
            out
        };
        assert_eq!(run("ls"), "0/\n");
        assert!(run("touch a.txt").contains("read-only"));
        assert_eq!(run("cd /0"), "");
        assert_eq!(run("pwd"), "/0\n");
        assert_eq!(run("echo hello > a.txt"), "");
        assert_eq!(run("echo \"world\" >> a.txt"), "");
        assert_eq!(run("cat a.txt"), "hello\nworld\n");
        assert_eq!(run("cp a.txt b.txt"), "");
        assert_eq!(run("mv b.txt c.txt"), "");
        assert_eq!(run("mv c.txt C.TXT"), "");
        assert_eq!(run("ls /0"), "a.txt  12\nc.txt  12\n");
        assert_eq!(run("rm a.txt"), "");
        assert_eq!(run("cat a.txt"), "cat: no such file or directory\n");
        assert_eq!(run("cd .."), "");
        assert_eq!(run("pwd"), "/\n");
    }
}
