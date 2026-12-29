//! FAT32 sobre un [`Disk`]: listar, leer, escribir, borrar y crear carpetas,
//! con nombres largos (solo ASCII; los demás caracteres se ven como `?`).

use crate::install::{Disk, DiskError};
use alloc::{string::String, vec, vec::Vec};

const SECTOR: usize = 512;
const ENTRY: usize = 32;
const DIRECTORY: u8 = 0x10;
const LABEL: u8 = 0x08;
const LONG_NAME: u8 = 0x0F;
const ARCHIVE: u8 = 0x20;
const FREE_MARK: u8 = 0xE5;
/// A partir de aquí, fin de cadena.
const END: u32 = 0x0FFF_FFF8;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Disk,
    Corrupt,
    NotFound,
    BadName,
    Full,
    IsDirectory,
    Exists,
    NotEmpty,
}

impl From<DiskError> for Error {
    fn from(_: DiskError) -> Self {
        Error::Disk
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    /// Primer sector del volumen en el disco.
    start: u64,
    per_cluster: u32,
    fat: u64,
    fat_sectors: u32,
    fats: u32,
    data: u64,
    root: u32,
    /// Grupos de datos; el primero es el 2.
    clusters: u32,
}

/// Una entrada de directorio.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: [u8; 11],
    /// El nombre largo, si lo tiene y corresponde a esta entrada.
    pub long: Option<String>,
    pub directory: bool,
    pub size: u32,
    cluster: u32,
}

/// Dónde está una entrada de 32 bytes.
#[derive(Clone, Copy)]
struct Slot {
    sector: u64,
    offset: usize,
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from(u16::from_le_bytes([data[at], data[at + 1]]))
}

fn long(data: &[u8], at: usize) -> u32 {
    word(data, at) | word(data, at + 2) << 16
}

fn read_sector(disk: &mut dyn Disk, sector: u64) -> Result<[u8; SECTOR], Error> {
    let mut data = [0; SECTOR];
    disk.read(sector, &mut data)?;
    Ok(data)
}

/// El volumen que empieza en `start`, si es FAT32 con sectores de 512 bytes.
pub fn open(disk: &mut dyn Disk, start: u64) -> Option<Volume> {
    let boot = read_sector(disk, start).ok()?;
    let per_cluster = u32::from(boot[13]);
    let (reserved, fats, fat_sectors) = (word(&boot, 14), u32::from(boot[16]), long(&boot, 36));
    // FAT12 y FAT16 declaran aquí el directorio raíz y el tamaño de su FAT.
    if boot[510..] != [0x55, 0xAA]
        || word(&boot, 11) != SECTOR as u32
        || !per_cluster.is_power_of_two()
        || reserved == 0
        || fats == 0
        || word(&boot, 17) != 0
        || word(&boot, 22) != 0
        || fat_sectors == 0
    {
        return None;
    }
    let total = u64::from(long(&boot, 32));
    let data = u64::from(reserved) + u64::from(fats) * u64::from(fat_sectors);
    let clusters = total.checked_sub(data)? / u64::from(per_cluster);
    // La FAT ha de tener sitio para todos los grupos, y el volumen, caber.
    let clusters = clusters.min(u64::from(fat_sectors) * 128 - 2) as u32;
    let root = long(&boot, 44);
    (start + total <= disk.sectors() && (2..clusters + 2).contains(&root)).then_some(Volume {
        start,
        per_cluster,
        fat: start + u64::from(reserved),
        fat_sectors,
        fats,
        data: start + data,
        root,
        clusters,
    })
}

/// Formatea como FAT32 vacío los `sectors` sectores que empiezan en `start`.
pub fn create(disk: &mut dyn Disk, start: u64, sectors: u32) -> Result<(), DiskError> {
    const RESERVED: u32 = 32;
    // Sectores por grupo según el tamaño, como hacen los formateadores.
    let per_cluster: u32 = match sectors {
        0..532_480 => 1,
        532_480..16_777_216 => 8,
        16_777_216..33_554_432 => 16,
        33_554_432..67_108_864 => 32,
        _ => 64,
    };
    // Cada sector de FAT describe 128 grupos; hay dos copias.
    let fat = (sectors - RESERVED).div_ceil(128 * per_cluster + 2);
    let mut boot = [0; SECTOR];
    let mut put = |at: usize, bytes: &[u8]| boot[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &[0xEB, 0x58, 0x90]);
    put(3, b"NANO    ");
    put(11, &512_u16.to_le_bytes());
    put(13, &[per_cluster as u8]);
    put(14, &(RESERVED as u16).to_le_bytes());
    put(16, &[2]);
    put(21, &[0xF8]);
    put(28, &u32::try_from(start).unwrap_or(0).to_le_bytes());
    put(32, &sectors.to_le_bytes());
    put(36, &fat.to_le_bytes());
    // Raíz en el grupo 2, información en el sector 1 y copia en el 6.
    put(44, &2_u32.to_le_bytes());
    put(48, &1_u16.to_le_bytes());
    put(50, &6_u16.to_le_bytes());
    put(64, &[0x80, 0, 0x29]);
    put(67, b"NANO");
    put(71, b"NANO DATA  ");
    put(82, b"FAT32   ");
    put(510, &[0x55, 0xAA]);
    let mut info = [0; SECTOR];
    info[..4].copy_from_slice(b"RRaA");
    info[484..488].copy_from_slice(b"rrAa");
    // Espacio libre desconocido.
    info[488..496].fill(0xFF);
    info[510..].copy_from_slice(&[0x55, 0xAA]);
    // Reservados, las dos FAT y la raíz, a cero.
    let used = u64::from(RESERVED + 2 * fat + per_cluster);
    let zeros = [0; 8 * SECTOR];
    for at in (0..used).step_by(8) {
        let length = (used - at).min(8) as usize * SECTOR;
        disk.write(start + at, &zeros[..length])?;
    }
    for copy in [0, 6] {
        disk.write(start + copy, &boot)?;
        disk.write(start + copy + 1, &info)?;
    }
    let mut first = [0; SECTOR];
    for (entry, value) in [0x0FFF_FFF8_u32, 0x0FFF_FFFF, 0x0FFF_FFFF]
        .iter()
        .enumerate()
    {
        first[entry * 4..][..4].copy_from_slice(&value.to_le_bytes());
    }
    disk.write(start + u64::from(RESERVED), &first)?;
    disk.write(start + u64::from(RESERVED + fat), &first)
}

/// Los volúmenes FAT32 del disco.
#[cfg(test)]
fn volumes(disk: &mut dyn Disk) -> Vec<Volume> {
    let starts = crate::files::partitions(disk);
    starts.into_iter().filter_map(|at| open(disk, at)).collect()
}
/// `nombre.ext` como se guarda en el directorio.
pub fn short_name(name: &[u8]) -> Option<[u8; 11]> {
    let mut parts = name.splitn(2, |&b| b == b'.');
    let (base, extension) = (parts.next()?, parts.next().unwrap_or_default());
    let allowed = |&b: &u8| b.is_ascii_alphanumeric() || b"_-~!#$%&'()@^`{}".contains(&b);
    if base.is_empty()
        || base.len() > 8
        || extension.len() > 3
        || !base.iter().chain(extension).all(allowed)
    {
        return None;
    }
    let mut short = [b' '; 11];
    short[..base.len()].copy_from_slice(base);
    short[8..8 + extension.len()].copy_from_slice(extension);
    short.make_ascii_uppercase();
    Some(short)
}

/// La suma del nombre corto que llevan las entradas de su nombre largo.
fn checksum(short: &[u8]) -> u8 {
    short
        .iter()
        .fold(0_u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// Los trece caracteres de una entrada de nombre largo.
const PIECES: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

/// Las entradas van de la última a la primera.
fn join(pieces: &[[u8; ENTRY]], short: &[u8]) -> Option<String> {
    let sum = checksum(short);
    if pieces.is_empty() || pieces.iter().any(|p| p[13] != sum) {
        return None;
    }
    let units = pieces
        .iter()
        .rev()
        .flat_map(|p| PIECES.map(|at| u16::from_le_bytes([p[at], p[at + 1]])));
    Some(
        units
            .take_while(|&unit| unit != 0)
            .map(|unit| match u8::try_from(unit) {
                Ok(byte) if byte.is_ascii() => char::from(byte),
                _ => '?',
            })
            .collect(),
    )
}

/// Un nombre que se puede crear.
fn valid(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.ends_with(b".")
        && !name.ends_with(b" ")
        && name
            .iter()
            .all(|b| (b' '..=b'~').contains(b) && !br#"\/:*?"<>|"#.contains(b))
}

/// El nombre corto número `n` para un nombre que no cabe en 8.3.
fn alias(name: &[u8], n: u32) -> [u8; 11] {
    let keep = |part: &[u8]| -> Vec<u8> {
        part.iter()
            .filter(|b| b.is_ascii_alphanumeric() || b"_-".contains(b))
            .map(u8::to_ascii_uppercase)
            .collect()
    };
    let dot = name.iter().rposition(|&b| b == b'.').filter(|&at| at > 0);
    let (stem, extension) = dot.map_or((name, &name[..0]), |at| (&name[..at], &name[at + 1..]));
    let tail = alloc::format!("~{n}");
    let mut base = keep(stem);
    base.truncate(8 - tail.len());
    base.extend_from_slice(tail.as_bytes());
    let mut short = [b' '; 11];
    short[..base.len()].copy_from_slice(&base);
    let extension = keep(extension);
    let length = extension.len().min(3);
    short[8..8 + length].copy_from_slice(&extension[..length]);
    short
}

/// Las entradas del nombre largo de `name`, en el orden del directorio.
fn pieces(name: &[u8], short: &[u8; 11]) -> Vec<[u8; ENTRY]> {
    let mut units: Vec<u16> = name.iter().map(|&b| u16::from(b)).collect();
    if !units.len().is_multiple_of(PIECES.len()) {
        units.push(0);
    }
    units.resize(units.len().next_multiple_of(PIECES.len()), 0xFFFF);
    let count = units.len() / PIECES.len();
    let mut entries: Vec<[u8; ENTRY]> = units
        .chunks(PIECES.len())
        .enumerate()
        .map(|(index, part)| {
            let mut raw = [0; ENTRY];
            let last = if index + 1 == count { 0x40 } else { 0 };
            raw[0] = (index + 1) as u8 | last;
            raw[11] = LONG_NAME;
            raw[13] = checksum(short);
            for (&at, unit) in PIECES.iter().zip(part) {
                raw[at..at + 2].copy_from_slice(&unit.to_le_bytes());
            }
            raw
        })
        .collect();
    entries.reverse();
    entries
}

/// Una entrada corta nueva. Fecha 1980-01-01: no hay reloj que consultar aquí.
fn record(short: &[u8; 11], attributes: u8, cluster: u32, size: u32) -> [u8; ENTRY] {
    let mut raw = [0; ENTRY];
    raw[..11].copy_from_slice(short);
    raw[11] = attributes;
    raw[16..18].copy_from_slice(&0x21_u16.to_le_bytes());
    raw[24..26].copy_from_slice(&0x21_u16.to_le_bytes());
    raw[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    raw[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    raw[28..32].copy_from_slice(&size.to_le_bytes());
    raw
}

fn put(disk: &mut dyn Disk, slot: Slot, raw: &[u8; ENTRY]) -> Result<(), Error> {
    let mut sector = read_sector(disk, slot.sector)?;
    sector[slot.offset..slot.offset + ENTRY].copy_from_slice(raw);
    Ok(disk.write(slot.sector, &sector)?)
}

impl Volume {
    pub fn bytes(&self) -> u64 {
        u64::from(self.clusters) * self.cluster_bytes() as u64
    }

    fn cluster_bytes(&self) -> usize {
        self.per_cluster as usize * SECTOR
    }

    fn sector_of(&self, cluster: u32) -> Result<u64, Error> {
        if !(2..self.clusters + 2).contains(&cluster) {
            return Err(Error::Corrupt);
        }
        Ok(self.data + u64::from(cluster - 2) * u64::from(self.per_cluster))
    }

    /// La entrada de la FAT, sin volver a leer el sector ya cargado. Solo para
    /// recorridos que no cambian la FAT.
    fn cached(
        &self,
        disk: &mut dyn Disk,
        cluster: u32,
        loaded: &mut (u64, [u8; SECTOR]),
    ) -> Result<u32, Error> {
        let at = self.fat + u64::from(cluster / 128);
        if loaded.0 != at {
            *loaded = (at, read_sector(disk, at)?);
        }
        Ok(long(&loaded.1, (cluster % 128) as usize * 4) & 0x0FFF_FFFF)
    }
    /// Cambia una entrada en todas las copias de la FAT.
    fn link(&self, disk: &mut dyn Disk, cluster: u32, value: u32) -> Result<(), Error> {
        for copy in 0..self.fats {
            let at =
                self.fat + u64::from(copy) * u64::from(self.fat_sectors) + u64::from(cluster / 128);
            let mut sector = read_sector(disk, at)?;
            let offset = (cluster % 128) as usize * 4;
            let kept = long(&sector, offset) & 0xF000_0000;
            sector[offset..offset + 4].copy_from_slice(&(kept | value).to_le_bytes());
            disk.write(at, &sector)?;
        }
        Ok(())
    }

    /// Los grupos de la cadena que empieza en `first`.
    fn chain(&self, disk: &mut dyn Disk, first: u32) -> Result<Vec<u32>, Error> {
        let mut chain = Vec::new();
        let mut loaded = (u64::MAX, [0; SECTOR]);
        let mut cluster = first;
        while cluster < END && cluster != 0 {
            self.sector_of(cluster)?;
            // Más largo que el volumen: hay un ciclo.
            if chain.len() >= self.clusters as usize {
                return Err(Error::Corrupt);
            }
            chain.push(cluster);
            cluster = self.cached(disk, cluster, &mut loaded)?;
        }
        Ok(chain)
    }

    /// Reserva y encadena `count` grupos libres.
    fn allocate(&self, disk: &mut dyn Disk, count: usize) -> Result<Vec<u32>, Error> {
        let mut free = Vec::new();
        let mut cluster = 2;
        let mut loaded = (u64::MAX, [0; SECTOR]);
        while free.len() < count && cluster < self.clusters + 2 {
            if self.cached(disk, cluster, &mut loaded)? == 0 {
                free.push(cluster);
            }
            cluster += 1;
        }
        if free.len() < count {
            return Err(Error::Full);
        }
        for (i, &cluster) in free.iter().enumerate() {
            let next = free.get(i + 1).copied().unwrap_or(0x0FFF_FFFF);
            self.link(disk, cluster, next)?;
        }
        Ok(free)
    }

    fn release(&self, disk: &mut dyn Disk, first: u32) -> Result<(), Error> {
        if first == 0 {
            return Ok(());
        }
        for cluster in self.chain(disk, first)? {
            self.link(disk, cluster, 0)?;
        }
        Ok(())
    }

    /// El recuento de libres deja de valer: se marca como desconocido.
    fn forget_free_count(&self, disk: &mut dyn Disk) -> Result<(), Error> {
        let info = word(&read_sector(disk, self.start)?, 48);
        if info == 0 || info == 0xFFFF {
            return Ok(());
        }
        let at = self.start + u64::from(info);
        let mut sector = read_sector(disk, at)?;
        if sector[..4] == *b"RRaA" {
            sector[488..496].fill(0xFF);
            disk.write(at, &sector)?;
        }
        Ok(())
    }

    fn slots(&self, disk: &mut dyn Disk, directory: u32) -> Result<Vec<Slot>, Error> {
        let mut slots = Vec::new();
        for cluster in self.chain(disk, directory)? {
            let first = self.sector_of(cluster)?;
            for sector in first..first + u64::from(self.per_cluster) {
                slots.extend((0..SECTOR / ENTRY).map(|i| Slot {
                    sector,
                    offset: i * ENTRY,
                }));
            }
        }
        Ok(slots)
    }

    /// Las entradas en uso, cada una con su sitio y los de su nombre largo.
    fn scan(
        &self,
        disk: &mut dyn Disk,
        directory: u32,
    ) -> Result<Vec<(Entry, Slot, Vec<Slot>)>, Error> {
        let mut entries = Vec::new();
        let mut long_name = Vec::new();
        let mut parts = Vec::new();
        let mut loaded = (u64::MAX, [0; SECTOR]);
        for slot in self.slots(disk, directory)? {
            if loaded.0 != slot.sector {
                loaded = (slot.sector, read_sector(disk, slot.sector)?);
            }
            let raw = &loaded.1[slot.offset..slot.offset + ENTRY];
            let attributes = raw[11];
            match raw[0] {
                0 => break,
                FREE_MARK | b'.' => {
                    long_name.clear();
                    parts.clear();
                }
                _ if attributes == LONG_NAME => {
                    long_name.push(slot);
                    let mut part = [0; ENTRY];
                    part.copy_from_slice(raw);
                    parts.push(part);
                }
                _ if attributes & LABEL != 0 => {
                    long_name.clear();
                    parts.clear();
                }
                _ => {
                    let mut name = [0; 11];
                    name.copy_from_slice(&raw[..11]);
                    let entry = Entry {
                        long: join(&core::mem::take(&mut parts), &name),
                        name,
                        directory: attributes & DIRECTORY != 0,
                        size: long(raw, 28),
                        cluster: word(raw, 20) << 16 | word(raw, 26),
                    };
                    entries.push((entry, slot, core::mem::take(&mut long_name)));
                }
            }
        }
        Ok(entries)
    }

    fn find(
        &self,
        disk: &mut dyn Disk,
        directory: u32,
        name: &[u8],
    ) -> Result<Option<(Entry, Slot, Vec<Slot>)>, Error> {
        let short = short_name(name);
        let entries = self.scan(disk, directory)?;
        Ok(entries.into_iter().find(|(e, ..)| {
            let long = e.long.as_ref().map(String::as_bytes);
            long.is_some_and(|long| long.eq_ignore_ascii_case(name)) || short == Some(e.name)
        }))
    }

    /// El grupo del directorio `path` (`a/b`); vacío es la raíz.
    fn directory(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<u32, Error> {
        let mut at = self.root;
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            let (entry, ..) = self.find(disk, at, part)?.ok_or(Error::NotFound)?;
            if !entry.directory {
                return Err(Error::NotFound);
            }
            at = entry.cluster;
        }
        Ok(at)
    }

    /// El directorio que contiene `path` y el nombre en él.
    fn parent<'a>(&self, disk: &mut dyn Disk, path: &'a [u8]) -> Result<(u32, &'a [u8]), Error> {
        let cut = path.iter().rposition(|&b| b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        if !valid(name) {
            return Err(Error::BadName);
        }
        Ok((self.directory(disk, folder)?, name))
    }

    pub fn list(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Vec<Entry>, Error> {
        let directory = self.directory(disk, path)?;
        Ok(self
            .scan(disk, directory)?
            .into_iter()
            .map(|e| e.0)
            .collect())
    }

    /// Los primeros `limit` bytes del archivo y su tamaño.
    pub fn read(
        &self,
        disk: &mut dyn Disk,
        path: &[u8],
        limit: usize,
    ) -> Result<(Vec<u8>, u32), Error> {
        self.read_from(disk, path, 0, limit)
    }

    /// Hasta `limit` bytes desde `offset`, y el tamaño del archivo. Del disco
    /// solo salen los grupos que hacen falta.
    pub fn read_from(
        &self,
        disk: &mut dyn Disk,
        path: &[u8],
        offset: u64,
        limit: usize,
    ) -> Result<(Vec<u8>, u32), Error> {
        let (directory, name) = self.parent(disk, path)?;
        let (entry, ..) = self.find(disk, directory, name)?.ok_or(Error::NotFound)?;
        if entry.directory {
            return Err(Error::IsDirectory);
        }
        let size = u64::from(entry.size);
        let offset = offset.min(size);
        let wanted = limit.min((size - offset) as usize);
        let step = self.cluster_bytes();
        let skip = (offset % step as u64) as usize;
        let mut data = Vec::new();
        // Sin tope fijo: lo que quepa en memoria.
        data.try_reserve_exact((skip + wanted).next_multiple_of(step))
            .map_err(|_| Error::Full)?;
        let mut cluster = entry.cluster;
        // El último sector leído de la FAT, que describe 128 grupos.
        let mut table = None;
        let mut before = offset / step as u64;
        let mut walked = 0;
        while wanted > 0 && data.len() < skip + wanted {
            // Fin antes de tiempo, o más largo que el volumen: un ciclo.
            if cluster >= END || cluster == 0 || walked >= self.clusters {
                return Err(Error::Corrupt);
            }
            let sector = self.sector_of(cluster)?;
            if before > 0 {
                before -= 1;
            } else {
                let start = data.len();
                data.resize(start + step, 0);
                disk.read(sector, &mut data[start..])?;
            }
            let at = self.fat + u64::from(cluster / 128);
            let links = match table {
                Some((held, links)) if held == at => links,
                _ => read_sector(disk, at)?,
            };
            table = Some((at, links));
            cluster = long(&links, (cluster % 128) as usize * 4) & 0x0FFF_FFFF;
            walked += 1;
        }
        data.truncate(skip + wanted);
        data.drain(..skip.min(data.len()));
        Ok((data, entry.size))
    }

    /// `count` sitios libres seguidos en el directorio; si no hay, lo amplía.
    fn free_slots(
        &self,
        disk: &mut dyn Disk,
        directory: u32,
        count: usize,
    ) -> Result<Vec<Slot>, Error> {
        loop {
            let mut found = Vec::new();
            for slot in self.slots(disk, directory)? {
                let first = read_sector(disk, slot.sector)?[slot.offset];
                if first == 0 || first == FREE_MARK {
                    found.push(slot);
                    if found.len() == count {
                        return Ok(found);
                    }
                } else {
                    found.clear();
                }
            }
            let chain = self.chain(disk, directory)?;
            let added = self.allocate(disk, 1)?[0];
            disk.write(self.sector_of(added)?, &vec![0; self.cluster_bytes()])?;
            self.link(disk, *chain.last().ok_or(Error::Corrupt)?, added)?;
        }
    }

    /// Añade la entrada de `name`. La corta se escribe la última: hasta
    /// entonces no existe.
    fn create(
        &self,
        disk: &mut dyn Disk,
        directory: u32,
        name: &[u8],
        attributes: u8,
        cluster: u32,
        size: u32,
    ) -> Result<(), Error> {
        let (short, long) = match short_name(name) {
            Some(short) => (short, Vec::new()),
            None => {
                let used = self.scan(disk, directory)?;
                let short = (1..10_000)
                    .map(|n| alias(name, n))
                    .find(|short| used.iter().all(|(e, ..)| e.name != *short))
                    .ok_or(Error::Full)?;
                (short, pieces(name, &short))
            }
        };
        let slots = self.free_slots(disk, directory, long.len() + 1)?;
        let entries = long
            .into_iter()
            .chain([record(&short, attributes, cluster, size)]);
        for (slot, raw) in slots.into_iter().zip(entries) {
            put(disk, slot, &raw)?;
        }
        Ok(())
    }

    /// Crea una carpeta vacía.
    pub fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        let (directory, name) = self.parent(disk, path)?;
        if self.find(disk, directory, name)?.is_some() {
            return Err(Error::Exists);
        }
        self.forget_free_count(disk)?;
        let cluster = self.allocate(disk, 1)?[0];
        let mut content = vec![0; self.cluster_bytes()];
        // En `..`, la raíz se escribe como 0.
        let above = if directory == self.root { 0 } else { directory };
        content[..ENTRY].copy_from_slice(&record(b".          ", DIRECTORY, cluster, 0));
        content[ENTRY..2 * ENTRY].copy_from_slice(&record(b"..         ", DIRECTORY, above, 0));
        disk.write(self.sector_of(cluster)?, &content)?;
        let made = self.create(disk, directory, name, DIRECTORY, cluster, 0);
        if made.is_err() {
            self.release(disk, cluster)?;
        }
        made
    }
    /// Crea o sustituye un archivo. Primero escribe los datos nuevos, luego la
    /// entrada y al final libera lo antiguo: un corte no deja el archivo a medias.
    pub fn write(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<(), Error> {
        let (directory, name) = self.parent(disk, path)?;
        let old = self.find(disk, directory, name)?;
        if old.as_ref().is_some_and(|(e, ..)| e.directory) {
            return Err(Error::IsDirectory);
        }
        let size = u32::try_from(data.len()).map_err(|_| Error::Full)?;
        self.forget_free_count(disk)?;
        let clusters = self.allocate(disk, data.len().div_ceil(self.cluster_bytes()))?;
        for (part, &cluster) in data.chunks(self.cluster_bytes()).zip(&clusters) {
            let mut full = vec![0; self.cluster_bytes()];
            full[..part.len()].copy_from_slice(part);
            disk.write(self.sector_of(cluster)?, &full)?;
        }
        let first = clusters.first().copied().unwrap_or(0);
        let Some((entry, slot, _)) = old else {
            let made = self.create(disk, directory, name, ARCHIVE, first, size);
            if made.is_err() {
                self.release(disk, first)?;
            }
            return made;
        };
        let mut sector = read_sector(disk, slot.sector)?;
        let raw = &mut sector[slot.offset..slot.offset + ENTRY];
        raw[11] = ARCHIVE;
        raw[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        raw[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        raw[28..32].copy_from_slice(&size.to_le_bytes());
        disk.write(slot.sector, &sector)?;
        self.release(disk, entry.cluster)
    }
    /// Añade `data` al final sin reescribir lo que ya había; si no existe, lo
    /// crea.
    pub fn append(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<(), Error> {
        let (directory, name) = self.parent(disk, path)?;
        let Some((entry, slot, _)) = self.find(disk, directory, name)? else {
            return self.write(disk, path, data);
        };
        if entry.directory {
            return Err(Error::IsDirectory);
        }
        if entry.size == 0 || entry.cluster == 0 {
            return self.write(disk, path, data);
        }
        let size = u64::from(entry.size) + data.len() as u64;
        let size = u32::try_from(size).map_err(|_| Error::Full)?;
        let cluster = self.cluster_bytes();
        let chain = self.chain(disk, entry.cluster)?;
        let used = entry.size as usize;
        if used > chain.len() * cluster {
            return Err(Error::Corrupt);
        }
        self.forget_free_count(disk)?;
        let room = data.len().min(chain.len() * cluster - used);
        let (head, tail) = data.split_at(room);
        let last = *chain.last().ok_or(Error::Corrupt)?;
        let added = self.allocate(disk, tail.len().div_ceil(cluster))?;
        for (part, &new) in tail.chunks(cluster).zip(&added) {
            let mut full = vec![0; cluster];
            full[..part.len()].copy_from_slice(part);
            disk.write(self.sector_of(new)?, &full)?;
        }
        // Lo que cabía en los grupos que ya tenía.
        let mut at = used;
        let mut head = head;
        while !head.is_empty() {
            let sector = self.sector_of(chain[at / cluster])? + (at % cluster / SECTOR) as u64;
            let mut full = read_sector(disk, sector)?;
            let offset = at % SECTOR;
            let part = head.len().min(SECTOR - offset);
            full[offset..offset + part].copy_from_slice(&head[..part]);
            disk.write(sector, &full)?;
            head = &head[part..];
            at += part;
        }
        if let Some(&first) = added.first() {
            self.link(disk, last, first)?;
        }
        let mut sector = read_sector(disk, slot.sector)?;
        let raw = &mut sector[slot.offset..slot.offset + ENTRY];
        raw[28..32].copy_from_slice(&size.to_le_bytes());
        disk.write(slot.sector, &sector)?;
        Ok(())
    }
    /// Borra una carpeta vacía.
    pub fn rmdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        let (directory, name) = self.parent(disk, path)?;
        let (entry, slot, long_name) = self.find(disk, directory, name)?.ok_or(Error::NotFound)?;
        if !entry.directory {
            return Err(Error::NotFound);
        }
        if !self.scan(disk, entry.cluster)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        self.forget_free_count(disk)?;
        for slot in long_name.into_iter().chain([slot]) {
            let mut sector = read_sector(disk, slot.sector)?;
            sector[slot.offset] = FREE_MARK;
            disk.write(slot.sector, &sector)?;
        }
        self.release(disk, entry.cluster)
    }

    pub fn remove(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(), Error> {
        let (directory, name) = self.parent(disk, path)?;
        let (entry, slot, long_name) = self.find(disk, directory, name)?.ok_or(Error::NotFound)?;
        if entry.directory {
            return Err(Error::IsDirectory);
        }
        self.forget_free_count(disk)?;
        for slot in long_name.into_iter().chain([slot]) {
            let mut sector = read_sector(disk, slot.sector)?;
            sector[slot.offset] = FREE_MARK;
            disk.write(slot.sector, &sector)?;
        }
        self.release(disk, entry.cluster)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub struct Ram(pub Vec<u8>);

    impl Disk for Ram {
        fn sectors(&self) -> u64 {
            (self.0.len() / SECTOR) as u64
        }

        fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
            let at = sector as usize * SECTOR;
            data.copy_from_slice(self.0.get(at..at + data.len()).ok_or(DiskError)?);
            Ok(())
        }

        fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
            let at = sector as usize * SECTOR;
            let room = self.0.get_mut(at..at + data.len()).ok_or(DiskError)?;
            room.copy_from_slice(data);
            Ok(())
        }
    }

    /// 200 sectores a partir de `start`: 32 reservados, dos FAT de un sector y
    /// grupos de un sector con la raíz en el 2.
    pub fn format(start: usize) -> Ram {
        let mut image = vec![0; (start + 200) * SECTOR];
        let volume = &mut image[start * SECTOR..];
        volume[11..13].copy_from_slice(&512_u16.to_le_bytes());
        volume[13] = 1;
        volume[14] = 32;
        volume[16] = 2;
        volume[32] = 200;
        volume[36] = 1;
        volume[44] = 2;
        volume[510..512].copy_from_slice(&[0x55, 0xAA]);
        for fat in [32, 33] {
            let at = fat * SECTOR;
            volume[at..at + 12].copy_from_slice(&[
                0xF8, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F,
            ]);
        }
        if start > 0 {
            image[446 + 4] = 0x0C;
            image[446 + 8..446 + 12].copy_from_slice(&(start as u32).to_le_bytes());
            image[510..512].copy_from_slice(&[0x55, 0xAA]);
        }
        Ram(image)
    }

    #[test]
    fn reads_from_the_middle_of_a_file() {
        let mut disk = format(0);
        let v = volumes(&mut disk)[0];
        let big: Vec<u8> = (0..60_000).map(|i| i as u8).collect();
        v.write(&mut disk, b"big.bin", &big).unwrap();
        // Trozos desde cualquier posición, también más allá del final.
        for at in [0, 1, 511, 512, 4097, 33_000, 59_999, 60_000, 70_000] {
            let from = at.min(big.len());
            let want = &big[from..(from + 5000).min(big.len())];
            let (got, _) = v.read_from(&mut disk, b"big.bin", at as u64, 5000).unwrap();
            assert_eq!(got, want, "desde {at}");
        }
    }

    #[test]
    fn writes_reads_and_removes() {
        for start in [0, 8] {
            let mut disk = format(start);
            let volume = volumes(&mut disk)[0];
            let long_text: Vec<u8> = (0..1500).map(|i| i as u8).collect();
            volume.write(&mut disk, b"notes.txt", &long_text).unwrap();
            volume.write(&mut disk, b"other", b"x").unwrap();
            assert_eq!(
                volume.read(&mut disk, b"NOTES.TXT", 4096).unwrap(),
                (long_text, 1500)
            );
            volume.write(&mut disk, b"notes.txt", b"short").unwrap();
            assert_eq!(volume.read(&mut disk, b"notes.txt", 3).unwrap().0, b"sho");
            assert_eq!(volume.list(&mut disk, b"").unwrap().len(), 2);
            volume.remove(&mut disk, b"notes.txt").unwrap();
            volume.remove(&mut disk, b"other").unwrap();
            assert!(volume.list(&mut disk, b"").unwrap().is_empty());
            // Todo liberado salvo la raíz.
            assert!((3..volume.clusters + 2).all(|c| volume.cached(
                &mut disk,
                c,
                &mut (u64::MAX, [0; SECTOR])
            ) == Ok(0)));
        }
    }

    #[test]
    fn grows_the_directory_and_reports_full() {
        let mut disk = format(0);
        let volume = volumes(&mut disk)[0];
        for i in 0..20 {
            let name = [b'f', b'0' + i / 10, b'0' + i % 10];
            volume.write(&mut disk, &name, b"").unwrap();
        }
        assert_eq!(volume.list(&mut disk, b"").unwrap().len(), 20);
        let huge = vec![0; 200 * SECTOR];
        assert_eq!(volume.write(&mut disk, b"big", &huge), Err(Error::Full));
    }

    #[test]
    fn keeps_long_names_and_makes_folders() {
        let mut disk = format(0);
        let volume = volumes(&mut disk)[0];
        volume.mkdir(&mut disk, b"nano").unwrap();
        volume.mkdir(&mut disk, b"nano/.local share").unwrap();
        assert_eq!(volume.mkdir(&mut disk, b"nano"), Err(Error::Exists));
        let first: &[u8] = b"nano/.local share/nano.calculator_1.0.0.nano";
        let second: &[u8] = b"nano/.local share/nano.calculator_1.1.0.nano";
        volume.write(&mut disk, first, b"one").unwrap();
        volume.write(&mut disk, second, b"two").unwrap();
        assert_eq!(
            volume
                .read(&mut disk, &first.to_ascii_uppercase(), 9)
                .unwrap()
                .0,
            b"one"
        );
        let names: Vec<_> = volume
            .list(&mut disk, b"nano/.local share")
            .unwrap()
            .into_iter()
            .filter_map(|e| e.long)
            .collect();
        assert_eq!(
            names,
            ["nano.calculator_1.0.0.nano", "nano.calculator_1.1.0.nano"]
        );
        volume.remove(&mut disk, first).unwrap();
        assert_eq!(volume.read(&mut disk, first, 9), Err(Error::NotFound));
        assert_eq!(volume.read(&mut disk, second, 9).unwrap().0, b"two");
    }

    #[test]
    fn rejects_bad_names_and_loops() {
        let mut disk = format(0);
        let volume = volumes(&mut disk)[0];
        assert_eq!(
            volume.write(&mut disk, b"bad|name", b""),
            Err(Error::BadName)
        );
        volume.link(&mut disk, 2, 2).unwrap();
        assert_eq!(volume.list(&mut disk, b"").err(), Some(Error::Corrupt));
    }
}
