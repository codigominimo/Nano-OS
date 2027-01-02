//! Las órdenes de archivos de la consola, como en Linux. La raíz `/` contiene
//! los volúmenes FAT32 de todos los discos, numerados: `/0`, `/1`…

use crate::install::{Disk, DiskError};
use crate::perms::{self, ENTER, READ, WRITE};
use crate::{exfat, ext4, fat32, ntfs};
use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;

pub struct Files {
    disks: Vec<Box<dyn Disk>>,
    /// Carpeta actual, sin la barra final; vacía es la raíz.
    current: String,
    /// Lo que `less` deja para que la consola lo enseñe por páginas.
    page: Option<String>,
    /// Quién usa la consola.
    pub(crate) user: String,
    /// Si puede con todo.
    pub(crate) admin: bool,
    /// El freno de las contraseñas.
    pub(crate) guard: crate::bruteforce::Guard,
    /// Cómo se comprueba una firma; sin ello no se exige ninguna.
    pub(crate) verify: Option<Verify>,
    /// Sesión live: los discos son del equipo y el sistema no escribe en ellos.
    pub(crate) live: bool,
    /// Si el primer disco es el volumen en memoria.
    in_memory: bool,
    /// Donde se ancla el registro de seguridad.
    pub(crate) anchor: Option<Box<dyn crate::audit::Anchor>>,
    /// Líneas del registro que esperan salir hacia otra máquina.
    pub outbox: Vec<String>,
    /// Cómo acabó la última orden: 0 bien. Es `$?`.
    pub status: u8,
}

/// Un disco en memoria: lo escrito se pierde al apagar.
struct Memory(&'static mut [u8]);

impl Memory {
    fn span(&mut self, sector: u64, length: usize) -> Result<&mut [u8], DiskError> {
        let at = usize::try_from(sector)
            .ok()
            .and_then(|s| s.checked_mul(512));
        at.and_then(|at| self.0.get_mut(at..at.checked_add(length)?))
            .ok_or(DiskError)
    }
}

impl Disk for Memory {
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

/// Si la firma Ed25519 es de la clave del sistema.
pub type Verify = fn(&[u8], &[u8; 64]) -> bool;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Disk,
    Corrupt,
    NotFound,
    BadName,
    Full,
    IsDirectory,
    Exists,
    NotEmpty,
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
            fat32::Error::NotEmpty => Error::NotEmpty,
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
            ext4::Error::Exists => Error::Exists,
            ext4::Error::NotEmpty => Error::NotEmpty,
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
            ntfs::Error::Exists => Error::Exists,
            ntfs::Error::NotEmpty => Error::NotEmpty,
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
            exfat::Error::Exists => Error::Exists,
            exfat::Error::NotEmpty => Error::NotEmpty,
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

    fn append(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.append(disk, path, data)?),
            Volume::Ext(v) => Ok(v.append(disk, path, data)?),
            Volume::Exfat(v) => Ok(v.append(disk, path, data)?),
            Volume::Ntfs(v) => Ok(v.append(disk, path, data)?),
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

    fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.mkdir(disk, path)?),
            Volume::Ext(v) => Ok(v.mkdir(disk, path)?),
            Volume::Exfat(v) => Ok(v.mkdir(disk, path)?),
            Volume::Ntfs(v) => Ok(v.mkdir(disk, path)?),
        }
    }

    fn rmdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        match self {
            Volume::Fat(v) => Ok(v.rmdir(disk, path)?),
            Volume::Ext(v) => Ok(v.rmdir(disk, path)?),
            Volume::Exfat(v) => Ok(v.rmdir(disk, path)?),
            Volume::Ntfs(v) => Ok(v.rmdir(disk, path)?),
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

/// Si `disk` es el medio del que arranca la sesión live.
pub fn holds_live(disk: &mut dyn Disk) -> bool {
    // La ISO grabada tal cual en una memoria: el descriptor ISO 9660 de Nano OS
    // está en el byte 32768.
    let mut descriptor = [0; 512];
    if disk.read(64, &mut descriptor).is_ok()
        && &descriptor[1..6] == b"CD001"
        && &descriptor[40..46] == b"NANOOS"
    {
        return true;
    }
    partitions(disk).into_iter().any(|start| {
        fat32::open(disk, start).is_some_and(|v| v.read(disk, b"EFI/NANO/LIVE", 8).is_ok())
    })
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
    Denied,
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
        Failure::Denied => tr!("permission denied", "permiso denegado"),
        Failure::TooBig => tr!("file too large", "archivo demasiado grande"),
        Failure::Fs(error) => match *error {
            Error::Disk => tr!("input/output error", "error de entrada o salida"),
            Error::Corrupt => tr!("damaged volume", "volumen dañado"),
            Error::NotFound => tr!("no such file or directory", "no existe"),
            Error::BadName => tr!("invalid file name", "nombre no válido"),
            Error::Full => tr!("no space left", "no queda espacio"),
            Error::IsDirectory => tr!("is a directory", "es un directorio"),
            Error::Exists => tr!("already exists", "ya existe"),
            Error::NotEmpty => tr!("directory not empty", "la carpeta no está vacía"),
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
            page: None,
            user: crate::users::FIRST.into(),
            admin: true,
            guard: crate::bruteforce::Guard::new(),
            verify: None,
            anchor: None,
            live: false,
            in_memory: false,
            outbox: Vec::new(),
            status: 0,
        }
    }

    /// En una sesión live el registro de seguridad solo queda en memoria.
    pub fn live(&mut self) {
        self.live = true;
    }

    /// Los discos del equipo, sin el volumen en memoria.
    pub fn into_disks(mut self) -> Vec<Box<dyn Disk>> {
        if self.in_memory {
            self.disks.remove(0);
        }
        self.disks
    }

    /// Formatea `memory` y la pone como volumen `/0`, por delante de los
    /// discos. `false` si no cabe un volumen.
    pub fn memory(&mut self, memory: &'static mut [u8]) -> bool {
        // El formato cuenta con que lo no escrito está a cero.
        memory.fill(0);
        let mut disk = Memory(memory);
        let sectors = disk.sectors();
        let made = exfat::create(&mut disk, 0, sectors).is_ok();
        if made {
            self.disks.insert(0, Box::new(disk));
            self.in_memory = true;
        }
        made
    }

    /// Recordar el registro de seguridad fuera del disco.
    pub fn anchor_in(&mut self, anchor: Box<dyn crate::audit::Anchor>) {
        self.anchor = Some(anchor);
    }

    /// Desde ahora solo se instalan y ejecutan aplicaciones firmadas.
    pub fn trust(&mut self, verify: Verify) {
        self.verify = Some(verify);
    }

    /// La ruta y el tamaño de la aplicación `name`: con `/` es una ruta; si
    /// no, se busca en la carpeta `bin` de cada volumen.
    pub fn program(&mut self, name: &str) -> Option<(String, u64)> {
        let paths: Vec<String> = match name.contains('/') {
            true => alloc::vec![String::from(name)],
            false => (0..self.volumes().len())
                .map(|n| alloc::format!("/{n}/bin/{name}"))
                .collect(),
        };
        paths.into_iter().find_map(|path| {
            self.may(&path, false, READ).ok()?;
            let (directory, size) = self.stat(&path).ok()?;
            (!directory).then(|| (self.full(&path), size))
        })
    }
    /// Lo que hace el sistema por su cuenta, sin mirar permisos.
    pub(crate) fn as_root<T>(&mut self, action: impl FnOnce(&mut Self) -> T) -> T {
        let before = core::mem::replace(&mut self.admin, true);
        let result = action(self);
        self.admin = before;
        result
    }

    fn may(&mut self, path: &str, directory: bool, want: u16) -> Result<(), Failure> {
        let full = resolve(&self.current, path);
        perms::check(self, &full, directory, want)
    }

    /// Crear, borrar o cambiar de nombre pide escribir en la carpeta.
    pub(crate) fn may_change(&mut self, path: &str) -> Result<(), Failure> {
        let full = resolve(&self.current, path);
        let parent = full.rsplit_once('/').map_or("", |p| p.0);
        perms::check(self, parent, true, WRITE | ENTER)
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
        self.may(path, false, READ)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let (data, size) = volume.read(self.disks[disk].as_mut(), inside.as_bytes(), usize::MAX)?;
        match size > data.len() as u64 {
            true => Err(Failure::TooBig),
            false => Ok(data),
        }
    }

    /// Hasta `limit` bytes desde `offset`, sin traer el resto del archivo.
    pub(crate) fn part(
        &mut self,
        path: &str,
        offset: u64,
        limit: usize,
    ) -> Result<Vec<u8>, Failure> {
        self.may(path, false, READ)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Error::IsDirectory)?;
        let disk = self.disks[disk].as_mut();
        let inside = inside.as_bytes();
        Ok(match volume {
            Volume::Fat(v) => v.read_from(disk, inside, offset, limit)?.0,
            Volume::Ext(v) => v.read_from(disk, inside, offset, limit)?.0,
            Volume::Exfat(v) => v.read_from(disk, inside, offset, limit)?.0,
            Volume::Ntfs(v) => v.read_from(disk, inside, offset, limit)?.0,
        })
    }

    pub(crate) fn save(&mut self, path: &str, data: &[u8]) -> Result<(), Failure> {
        // En la raíz solo están los volúmenes: no se crea nada.
        if resolve(&self.current, path).matches('/').count() < 2 {
            return Err(Failure::ReadOnlyRoot);
        }
        let new = self.as_root(|files| files.stat(path).is_err());
        match new {
            true => self.may_change(path)?,
            false => self.may(path, false, WRITE)?,
        }
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        volume.write(self.disks[disk].as_mut(), inside.as_bytes(), data)?;
        if new {
            perms::created(self, &resolve(&self.current, path), false);
        }
        Ok(())
    }

    /// Añade `data` al final del archivo, que se crea si no está.
    pub(crate) fn add(&mut self, path: &str, data: &[u8]) -> Result<(), Failure> {
        if self.as_root(|files| files.stat(path).is_err()) {
            return self.save(path, data);
        }
        self.may(path, false, WRITE)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        volume.append(self.disks[disk].as_mut(), inside.as_bytes(), data)?;
        Ok(())
    }
    pub(crate) fn remove(&mut self, path: &str) -> Result<(), Failure> {
        self.may_change(path)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        volume.remove(self.disks[disk].as_mut(), inside.as_bytes())?;
        perms::moved(self, &resolve(&self.current, path), None);
        Ok(())
    }

    pub(crate) fn mkdir(&mut self, path: &str) -> Result<(), Failure> {
        self.may_change(path)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        volume.mkdir(self.disks[disk].as_mut(), inside.as_bytes())?;
        perms::created(self, &resolve(&self.current, path), true);
        Ok(())
    }

    pub(crate) fn volume_count(&mut self) -> usize {
        self.volumes().len()
    }

    pub(crate) fn holds_system(&mut self, number: usize) -> bool {
        self.volumes().len() > number
    }

    /// Los nombres que hay en la carpeta `path`.
    pub(crate) fn names(&mut self, path: &str) -> Result<Vec<String>, Failure> {
        self.may(path, true, READ)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        let entries = volume.list(self.disks[disk].as_mut(), inside.as_bytes())?;
        Ok(entries.into_iter().map(|e| e.name).collect())
    }

    /// Lo que hay en `path`, que puede ser la raíz.
    pub(crate) fn entries(&mut self, path: &str) -> Result<Vec<Entry>, Failure> {
        self.may(path, true, READ)?;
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
        self.may(path, false, 0)?;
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

    pub(crate) fn change(&mut self, path: &str) -> Result<(), Failure> {
        self.may(path, true, ENTER)?;
        if let Some((disk, volume, inside)) = self.locate(path)? {
            volume.list(self.disks[disk].as_mut(), inside.as_bytes())?;
        }
        self.current = resolve(&self.current, path);
        Ok(())
    }

    pub(crate) fn rmdir(&mut self, path: &str) -> Result<(), Failure> {
        self.may_change(path)?;
        let (disk, volume, inside) = self.locate(path)?.ok_or(Failure::ReadOnlyRoot)?;
        if inside.is_empty() {
            return Err(Failure::ReadOnlyRoot);
        }
        volume.rmdir(self.disks[disk].as_mut(), inside.as_bytes())?;
        perms::moved(self, &resolve(&self.current, path), None);
        Ok(())
    }

    /// `path` absoluta; la raíz es la cadena vacía.
    pub(crate) fn full(&self, path: &str) -> String {
        resolve(&self.current, path)
    }

    /// Si dos rutas absolutas son el mismo archivo.
    pub(crate) fn same(&mut self, a: &str, b: &str) -> bool {
        matches!(self.locate(a), Ok(Some((_, volume, _))) if volume.same(a, b))
    }

    pub(crate) fn page(&mut self, text: String) {
        self.page = Some(text);
    }

    pub(crate) fn take_page(&mut self) -> Option<String> {
        self.page.take()
    }

    /// Las formas de acabar la ruta `word`: cuánto de ella es el principio del
    /// nombre y los nombres que empiezan así.
    pub(crate) fn complete(&mut self, word: &str) -> (usize, Vec<String>) {
        let cut = word.rfind('/').map_or(0, |at| at + 1);
        let (folder, start) = word.split_at(cut);
        let folder = if folder.is_empty() { "." } else { folder };
        let found = self.entries(folder).unwrap_or_default();
        let names = found
            .into_iter()
            .filter(|e| e.name.starts_with(start))
            .map(|e| {
                let end = if e.directory { "/" } else { " " };
                [&e.name, end].concat()
            })
            .collect();
        (start.len(), names)
    }
    pub(crate) fn df(&mut self, out: &mut dyn Write) {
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
        let line = core::str::from_utf8(line).unwrap_or_default();
        crate::commands::run(self, line, out);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fat32::tests::format;

    #[test]
    fn appends_on_every_format() {
        const SECTORS: usize = 70_000;
        let byte = |i: usize| (i * 7 % 251) as u8;
        for name in ["fat32", "exfat", "ext4", "ntfs"] {
            let mut disk = crate::fat32::tests::Ram(alloc::vec![0; SECTORS * 512]);
            let n = SECTORS as u64;
            match name {
                "fat32" => crate::fat32::create(&mut disk, 0, n as u32).unwrap(),
                "exfat" => crate::exfat::create(&mut disk, 0, n).unwrap(),
                "ext4" => crate::ext4::create(&mut disk, 0, n).unwrap(),
                _ => crate::ntfs::create(&mut disk, 0, n).unwrap(),
            }
            let mut files = Files::new(alloc::vec![Box::new(disk)]);
            let mut expected = Vec::new();
            // Dentro del último grupo, justo hasta su borde y muchos más allá;
            // con otro archivo en medio para que deje de ir seguido.
            for (turn, size) in [5, 700, 3391, 4096, 1, 70_000, 33].into_iter().enumerate() {
                let start = expected.len();
                expected.extend((start..start + size).map(byte));
                files.add("/0/log", &expected[start..]).unwrap();
                let other = alloc::format!("/0/other{turn}");
                files.save(&other, &[turn as u8; 5000]).unwrap();
                assert_eq!(files.whole("/0/log").unwrap(), expected, "{name} {turn}");
            }
            files.save("/0/empty", b"").unwrap();
            files.add("/0/empty", b"now").unwrap();
            assert_eq!(files.whole("/0/empty").unwrap(), b"now", "{name}");
            if let Ok(path) = std::env::var("NANO_APPEND_MADE") {
                let disk = files.disks[0].as_mut();
                let mut all = alloc::vec![0; SECTORS * 512];
                disk.read(0, &mut all).unwrap();
                std::fs::write(alloc::format!("{path}.{name}"), all).unwrap();
            }
        }
    }

    #[test]
    fn knows_a_stick_written_with_the_iso() {
        let disk = Box::leak(alloc::vec![0; 1 << 20].into_boxed_slice());
        disk[32769..32774].copy_from_slice(b"CD001");
        disk[32808..32814].copy_from_slice(b"NANOOS");
        assert!(holds_live(&mut Memory(disk)));
        let other = Box::leak(alloc::vec![0; 1 << 20].into_boxed_slice());
        assert!(!holds_live(&mut Memory(other)));
    }

    #[test]
    fn puts_a_memory_volume_first() {
        let mut files = Files::new(alloc::vec![Box::new(format(0))]);
        assert!(!files.memory(Vec::leak(alloc::vec![0; 4096])));
        assert!(files.memory(Vec::leak(alloc::vec![0xAA; 8 << 20])));
        let mut run = |line: &str| {
            let mut out = String::new();
            files.run(line.as_bytes(), &mut out);
            out
        };
        assert_eq!(run("ls /"), "0/\n1/\n");
        assert_eq!(run("mkdir -p /0/etc"), "");
        assert_eq!(run("echo ñandú > /0/etc/año"), "");
        assert_eq!(run("cat /0/etc/año"), "ñandú\n");
        assert_eq!(run("ls /1"), "");
        let mut disks = files.into_disks();
        assert_eq!(disks.len(), 1);
        assert!(!holds_live(disks[0].as_mut()));
        let mut files = Files::new(disks);
        for line in ["mkdir -p /0/EFI/NANO", "echo 1 > /0/EFI/NANO/LIVE"] {
            files.run(line.as_bytes(), &mut String::new());
        }
        assert!(holds_live(files.into_disks()[0].as_mut()));
    }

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
        assert_eq!(run("cat a.txt"), "cat: a.txt: no such file or directory\n");
        assert_eq!(run("cd .."), "");
        assert_eq!(run("pwd"), "/\n");
    }
}
