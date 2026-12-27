//! FAT32 sobre un [`Disk`]: listar, leer, escribir y borrar. Solo nombres 8.3;
//! los largos de otros sistemas se ven por su nombre corto.

use crate::install::{Disk, DiskError};
use alloc::{vec, vec::Vec};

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
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub name: [u8; 11],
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
fn open(disk: &mut dyn Disk, start: u64) -> Option<Volume> {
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

/// Los volúmenes FAT32 del disco: entero, por particiones MBR o por GPT.
pub fn volumes(disk: &mut dyn Disk) -> Vec<Volume> {
    if let Some(whole) = open(disk, 0) {
        return vec![whole];
    }
    let mut found = Vec::new();
    let Ok(first) = read_sector(disk, 0) else {
        return found;
    };
    if first[510..] != [0x55, 0xAA] {
        return found;
    }
    let (entries, _) = first[446..510].as_chunks::<16>();
    let entries = entries.iter();
    if entries.clone().any(|e| e[4] == 0xEE) {
        let Ok(header) = read_sector(disk, 1) else {
            return found;
        };
        if &header[..8] != b"EFI PART" || long(&header, 84) != 128 {
            return found;
        }
        let table = u64::from(long(&header, 72));
        for index in 0..long(&header, 80).min(128) {
            let Ok(sector) = read_sector(disk, table + u64::from(index / 4)) else {
                break;
            };
            let entry = &sector[(index % 4) as usize * 128..][..128];
            let start = u64::from(long(entry, 32)) | u64::from(long(entry, 36)) << 32;
            if entry[..16] != [0; 16] {
                found.extend(open(disk, start));
            }
        }
    } else {
        for entry in entries.filter(|e| e[4] != 0) {
            found.extend(open(disk, u64::from(long(entry, 8))));
        }
    }
    found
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

    fn next(&self, disk: &mut dyn Disk, cluster: u32) -> Result<u32, Error> {
        let sector = read_sector(disk, self.fat + u64::from(cluster / 128))?;
        Ok(long(&sector, (cluster % 128) as usize * 4) & 0x0FFF_FFFF)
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
        let mut cluster = first;
        while cluster < END && cluster != 0 {
            self.sector_of(cluster)?;
            // Más largo que el volumen: hay un ciclo.
            if chain.len() >= self.clusters as usize {
                return Err(Error::Corrupt);
            }
            chain.push(cluster);
            cluster = self.next(disk, cluster)?;
        }
        Ok(chain)
    }

    /// Reserva y encadena `count` grupos libres.
    fn allocate(&self, disk: &mut dyn Disk, count: usize) -> Result<Vec<u32>, Error> {
        let mut free = Vec::new();
        let mut cluster = 2;
        while free.len() < count && cluster < self.clusters + 2 {
            if self.next(disk, cluster)? == 0 {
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
        let mut loaded = (u64::MAX, [0; SECTOR]);
        for slot in self.slots(disk, directory)? {
            if loaded.0 != slot.sector {
                loaded = (slot.sector, read_sector(disk, slot.sector)?);
            }
            let raw = &loaded.1[slot.offset..slot.offset + ENTRY];
            let attributes = raw[11];
            match raw[0] {
                0 => break,
                FREE_MARK | b'.' => long_name.clear(),
                _ if attributes == LONG_NAME => long_name.push(slot),
                _ if attributes & LABEL != 0 => long_name.clear(),
                _ => {
                    let mut name = [0; 11];
                    name.copy_from_slice(&raw[..11]);
                    let entry = Entry {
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
        name: [u8; 11],
    ) -> Result<Option<(Entry, Slot, Vec<Slot>)>, Error> {
        let entries = self.scan(disk, directory)?;
        Ok(entries.into_iter().find(|(e, ..)| e.name == name))
    }

    /// El grupo del directorio `path` (`a/b`); vacío es la raíz.
    fn directory(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<u32, Error> {
        let mut at = self.root;
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            let name = short_name(part).ok_or(Error::BadName)?;
            let (entry, ..) = self.find(disk, at, name)?.ok_or(Error::NotFound)?;
            if !entry.directory {
                return Err(Error::NotFound);
            }
            at = entry.cluster;
        }
        Ok(at)
    }

    /// El directorio que contiene `path` y el nombre en él.
    fn parent(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(u32, [u8; 11]), Error> {
        let cut = path.iter().rposition(|&b| b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        let name = short_name(name).ok_or(Error::BadName)?;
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
        let (directory, name) = self.parent(disk, path)?;
        let (entry, ..) = self.find(disk, directory, name)?.ok_or(Error::NotFound)?;
        if entry.directory {
            return Err(Error::IsDirectory);
        }
        let wanted = limit.min(entry.size as usize);
        let mut data = Vec::new();
        if wanted > 0 {
            for cluster in self.chain(disk, entry.cluster)? {
                let mut part = vec![0; self.cluster_bytes()];
                disk.read(self.sector_of(cluster)?, &mut part)?;
                data.extend_from_slice(&part);
                if data.len() >= wanted {
                    break;
                }
            }
        }
        if data.len() < wanted {
            return Err(Error::Corrupt);
        }
        data.truncate(wanted);
        Ok((data, entry.size))
    }

    /// Un sitio libre en el directorio; si no queda, lo amplía.
    fn free_slot(&self, disk: &mut dyn Disk, directory: u32) -> Result<Slot, Error> {
        for slot in self.slots(disk, directory)? {
            let first = read_sector(disk, slot.sector)?[slot.offset];
            if first == 0 || first == FREE_MARK {
                return Ok(slot);
            }
        }
        let chain = self.chain(disk, directory)?;
        let added = self.allocate(disk, 1)?[0];
        let sector = self.sector_of(added)?;
        disk.write(sector, &vec![0; self.cluster_bytes()])?;
        self.link(disk, *chain.last().ok_or(Error::Corrupt)?, added)?;
        Ok(Slot { sector, offset: 0 })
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
        let slot = match &old {
            Some((_, slot, _)) => *slot,
            None => self.free_slot(disk, directory)?,
        };
        let mut sector = read_sector(disk, slot.sector)?;
        let raw = &mut sector[slot.offset..slot.offset + ENTRY];
        if old.is_none() {
            raw.fill(0);
            raw[..11].copy_from_slice(&name);
            // Fecha 1980-01-01: no hay reloj que consultar aquí.
            raw[16..18].copy_from_slice(&0x21_u16.to_le_bytes());
            raw[24..26].copy_from_slice(&0x21_u16.to_le_bytes());
        }
        raw[11] = ARCHIVE;
        raw[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        raw[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        raw[28..32].copy_from_slice(&size.to_le_bytes());
        disk.write(slot.sector, &sector)?;
        match old {
            Some((entry, ..)) => self.release(disk, entry.cluster),
            None => Ok(()),
        }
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
            assert!((3..volume.clusters + 2).all(|c| volume.next(&mut disk, c) == Ok(0)));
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
    fn rejects_bad_names_and_loops() {
        let mut disk = format(0);
        let volume = volumes(&mut disk)[0];
        assert_eq!(
            volume.write(&mut disk, b"too long name", b""),
            Err(Error::BadName)
        );
        volume.link(&mut disk, 2, 2).unwrap();
        assert_eq!(volume.list(&mut disk, b"").err(), Some(Error::Corrupt));
    }
}
