//! exFAT sobre un [`Disk`]: listar, leer, escribir y borrar. Mientras escribe
//! deja el volumen marcado como sucio; si ya lo está, no escribe.

use crate::install::Disk;
use alloc::{string::String, vec, vec::Vec};

const SECTOR: usize = 512;
const ENTRY: usize = 32;
const BITMAP: u8 = 0x81;
const UPCASE: u8 = 0x82;
const FILE: u8 = 0x85;
const STREAM: u8 = 0xC0;
const NAME: u8 = 0xC1;
const IN_USE: u8 = 0x80;
const DIRECTORY: u16 = 0x10;
const ARCHIVE: u16 = 0x20;
const READ_ONLY: u16 = 0x01;
/// Los datos ocupan grupos seguidos y la FAT no se usa.
const CONTIGUOUS: u8 = 0x02;
const DIRTY: u16 = 0x02;
const END: u32 = 0xFFFF_FFFF;
/// 1980-01-01: no hay reloj que consultar aquí.
const EPOCH: u32 = 0x0021_0000;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Disk,
    Corrupt,
    NotFound,
    BadName,
    Full,
    IsDirectory,
    ReadOnly,
    Exists,
    NotEmpty,
}

type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Volume {
    start: u64,
    fat: u64,
    fats: u8,
    heap: u64,
    per_cluster: u32,
    clusters: u32,
    root: u32,
}

pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: u64,
}

/// Dónde está una entrada de 32 bytes.
#[derive(Clone, Copy)]
struct Slot {
    sector: u64,
    offset: usize,
}

/// El conjunto de entradas de un archivo y lo que dice de él.
#[derive(Clone)]
struct Set {
    slots: Vec<Slot>,
    raw: Vec<u8>,
}

impl Set {
    fn attributes(&self) -> u16 {
        u16_at(&self.raw, 4)
    }

    fn directory(&self) -> bool {
        self.attributes() & DIRECTORY != 0
    }

    fn flags(&self) -> u8 {
        self.raw[ENTRY + 1]
    }

    fn valid(&self) -> u64 {
        u64_at(&self.raw, ENTRY + 8)
    }

    fn first(&self) -> u32 {
        u32_at(&self.raw, ENTRY + 20)
    }

    fn length(&self) -> u64 {
        u64_at(&self.raw, ENTRY + 24)
    }

    fn name(&self) -> Vec<u16> {
        let length = usize::from(self.raw[ENTRY + 3]);
        let units = self.raw[2 * ENTRY..]
            .as_chunks::<ENTRY>()
            .0
            .iter()
            .filter(|e| e[0] == NAME)
            .flat_map(|e| e[2..].as_chunks::<2>().0);
        units.take(length).map(|&c| u16::from_le_bytes(c)).collect()
    }

    fn point(&mut self, flags: u8, first: u32, length: u64) {
        self.raw[ENTRY + 1] = flags;
        put64(&mut self.raw, ENTRY + 8, length);
        put32(&mut self.raw, ENTRY + 20, first);
        put64(&mut self.raw, ENTRY + 24, length);
    }

    /// La suma cubre todo el conjunto menos ella misma.
    fn seal(&mut self) {
        let sum = self
            .raw
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != 2 && i != 3)
            .fold(0_u16, |sum, (_, &b)| {
                sum.rotate_right(1).wrapping_add(u16::from(b))
            });
        self.raw[2..4].copy_from_slice(&sum.to_le_bytes());
    }
}

/// Una carpeta: sus grupos y, salvo la raíz, el conjunto que la describe.
struct Folder {
    first: u32,
    set: Option<Set>,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16_at(data, at)) | u32::from(u16_at(data, at + 2)) << 16
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u64::from(u32_at(data, at)) | u64::from(u32_at(data, at + 4)) << 32
}

fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn read_sector(disk: &mut dyn Disk, sector: u64) -> Result<[u8; SECTOR]> {
    let mut data = [0; SECTOR];
    disk.read(sector, &mut data).map_err(|_| Error::Disk)?;
    Ok(data)
}

fn write_sector(disk: &mut dyn Disk, sector: u64, data: &[u8]) -> Result<()> {
    disk.write(sector, data).map_err(|_| Error::Disk)
}

/// El volumen que empieza en `start`, si es exFAT con sectores de 512 bytes.
pub fn open(disk: &mut dyn Disk, start: u64) -> Option<Volume> {
    let boot = read_sector(disk, start).ok()?;
    if &boot[3..11] != b"EXFAT   " || boot[510..] != [0x55, 0xAA] || boot[108] != 9 {
        return None;
    }
    let shift = boot[109];
    let length = u64_at(&boot, 72);
    let volume = Volume {
        start,
        fat: start + u64::from(u32_at(&boot, 80)),
        fats: boot[110],
        heap: start + u64::from(u32_at(&boot, 88)),
        per_cluster: 1_u32.checked_shl(u32::from(shift))?,
        clusters: u32_at(&boot, 92),
        root: u32_at(&boot, 96),
    };
    let end = volume.heap + u64::from(volume.clusters) * u64::from(volume.per_cluster);
    let fits = shift <= 16
        && length <= disk.sectors().saturating_sub(start)
        && end <= start + length
        && u64::from(u32_at(&boot, 84)) * 128 >= u64::from(volume.clusters) + 2
        && volume.holds(volume.root);
    fits.then_some(volume)
}

impl Volume {
    pub fn bytes(&self) -> u64 {
        u64::from(self.clusters) * self.cluster_bytes()
    }

    fn cluster_bytes(&self) -> u64 {
        u64::from(self.per_cluster) * SECTOR as u64
    }

    fn holds(&self, cluster: u32) -> bool {
        (2..self.clusters.saturating_add(2)).contains(&cluster)
    }

    fn sector_of(&self, cluster: u32) -> Result<u64> {
        if !self.holds(cluster) {
            return Err(Error::Corrupt);
        }
        Ok(self.heap + u64::from(cluster - 2) * u64::from(self.per_cluster))
    }

    fn next(&self, disk: &mut dyn Disk, cluster: u32) -> Result<u32> {
        let sector = read_sector(disk, self.fat + u64::from(cluster / 128))?;
        Ok(u32_at(&sector, (cluster % 128) as usize * 4))
    }

    fn link(&self, disk: &mut dyn Disk, cluster: u32, value: u32) -> Result<()> {
        let at = self.fat + u64::from(cluster / 128);
        let mut sector = read_sector(disk, at)?;
        put32(&mut sector, (cluster % 128) as usize * 4, value);
        write_sector(disk, at, &sector)
    }

    /// Los primeros `count` grupos de unos datos que empiezan en `first`.
    fn chain(
        &self,
        disk: &mut dyn Disk,
        first: u32,
        contiguous: bool,
        count: u64,
    ) -> Result<Vec<u32>> {
        if count > u64::from(self.clusters) {
            return Err(Error::Corrupt);
        }
        let mut chain = Vec::new();
        let mut cluster = first;
        while (chain.len() as u64) < count {
            if !self.holds(cluster) {
                return Err(Error::Corrupt);
            }
            chain.push(cluster);
            cluster = if contiguous {
                cluster + 1
            } else {
                self.next(disk, cluster)?
            };
        }
        Ok(chain)
    }

    /// Los grupos de una carpeta. La raíz no tiene longitud: se sigue la FAT.
    fn folder_chain(&self, disk: &mut dyn Disk, folder: &Folder) -> Result<Vec<u32>> {
        if let Some(set) = &folder.set {
            let count = set.length().div_ceil(self.cluster_bytes());
            return self.chain(disk, folder.first, set.flags() & CONTIGUOUS != 0, count);
        }
        let mut chain = Vec::new();
        let mut cluster = folder.first;
        while cluster != END {
            // Más largo que el volumen: hay un ciclo.
            if !self.holds(cluster) || chain.len() >= self.clusters as usize {
                return Err(Error::Corrupt);
            }
            chain.push(cluster);
            cluster = self.next(disk, cluster)?;
        }
        Ok(chain)
    }

    fn slots(&self, disk: &mut dyn Disk, folder: &Folder) -> Result<Vec<Slot>> {
        let mut slots = Vec::new();
        for cluster in self.folder_chain(disk, folder)? {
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

    /// Las entradas en uso de la carpeta, leídas con un sector en memoria.
    fn entries(
        &self,
        disk: &mut dyn Disk,
        folder: &Folder,
        visit: &mut dyn FnMut(Slot, &[u8]),
    ) -> Result<()> {
        let mut loaded = (u64::MAX, [0; SECTOR]);
        for slot in self.slots(disk, folder)? {
            if loaded.0 != slot.sector {
                loaded = (slot.sector, read_sector(disk, slot.sector)?);
            }
            let raw = &loaded.1[slot.offset..slot.offset + ENTRY];
            if raw[0] == 0 {
                break;
            }
            visit(slot, raw);
        }
        Ok(())
    }

    fn sets(&self, disk: &mut dyn Disk, folder: &Folder) -> Result<Vec<Set>> {
        let mut sets = Vec::new();
        let mut open: Option<(Set, usize)> = None;
        self.entries(disk, folder, &mut |slot, raw| {
            if raw[0] == FILE {
                let set = Set {
                    slots: vec![slot],
                    raw: raw.to_vec(),
                };
                open = Some((set, usize::from(raw[1]) + 1));
            } else if let Some((set, total)) = &mut open {
                // Las secundarias tienen el bit 6 y el de en uso.
                if raw[0] & 0xC0 != 0xC0 {
                    open = None;
                    return;
                }
                set.slots.push(slot);
                set.raw.extend_from_slice(raw);
                if set.slots.len() == *total {
                    if *total >= 3 && set.raw[ENTRY] == STREAM {
                        sets.push(set.clone());
                    }
                    open = None;
                }
            }
        })?;
        Ok(sets)
    }

    /// La primera entrada de ese tipo en la raíz: grupo y bytes que describe.
    fn special(&self, disk: &mut dyn Disk, kind: u8) -> Result<(u32, u64)> {
        let root = Folder {
            first: self.root,
            set: None,
        };
        let mut found = None;
        self.entries(disk, &root, &mut |_, raw| {
            // El mapa del segundo FAT, si lo hay, no interesa.
            if raw[0] == kind && (kind != BITMAP || raw[1] & 1 == 0) {
                found.get_or_insert((u32_at(raw, 20), u64_at(raw, 24)));
            }
        })?;
        found.ok_or(Error::Corrupt)
    }

    /// La tabla de mayúsculas del volumen, sin comprimir.
    fn upcase(&self, disk: &mut dyn Disk) -> Result<Vec<(u16, u16)>> {
        let (first, length) = self.special(disk, UPCASE)?;
        let clusters = self.chain(disk, first, false, length.div_ceil(self.cluster_bytes()))?;
        // Solo se guardan las letras que cambian.
        let mut changes = Vec::new();
        let (mut code, mut left, mut run) = (0_u32, length / 2, false);
        for cluster in clusters {
            let start = self.sector_of(cluster)?;
            for sector in start..start + u64::from(self.per_cluster) {
                if left == 0 {
                    break;
                }
                let data = read_sector(disk, sector)?;
                for &pair in data.as_chunks::<2>().0 {
                    if left == 0 {
                        break;
                    }
                    left -= 1;
                    let value = u16::from_le_bytes(pair);
                    if run {
                        code += u32::from(value);
                        run = false;
                    } else if value == 0xFFFF {
                        run = true;
                    } else {
                        if let Ok(from) = u16::try_from(code)
                            && from != value
                        {
                            changes.push((from, value));
                        }
                        code += 1;
                    }
                }
            }
        }
        Ok(changes)
    }

    fn fold(table: &[(u16, u16)], name: &[u16]) -> Vec<u16> {
        name.iter()
            .map(|&c| {
                table
                    .binary_search_by_key(&c, |&(from, _)| from)
                    .map_or(c, |at| table[at].1)
            })
            .collect()
    }

    fn find(&self, disk: &mut dyn Disk, folder: &Folder, name: &[u16]) -> Result<Option<Set>> {
        let table = self.upcase(disk)?;
        let wanted = Self::fold(&table, name);
        let sets = self.sets(disk, folder)?;
        Ok(sets
            .into_iter()
            .find(|s| Self::fold(&table, &s.name()) == wanted))
    }

    fn folder(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Folder> {
        let mut folder = Folder {
            first: self.root,
            set: None,
        };
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            let name = units(part)?;
            let set = self.find(disk, &folder, &name)?.ok_or(Error::NotFound)?;
            if !set.directory() {
                return Err(Error::NotFound);
            }
            folder = Folder {
                first: set.first(),
                set: Some(set),
            };
        }
        Ok(folder)
    }

    /// La carpeta que contiene `path` y el nombre en ella.
    fn parent(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(Folder, Vec<u16>)> {
        let cut = path.iter().rposition(|&b| b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        let name = units(name)?;
        Ok((self.folder(disk, folder)?, name))
    }

    pub fn list(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Vec<Entry>> {
        let folder = self.folder(disk, path)?;
        let sets = self.sets(disk, &folder)?.into_iter();
        Ok(sets
            .map(|set| Entry {
                name: String::from_utf16_lossy(&set.name()),
                directory: set.directory(),
                size: set.length(),
            })
            .collect())
    }

    /// Los primeros `limit` bytes del archivo y su tamaño.
    pub fn read(&self, disk: &mut dyn Disk, path: &[u8], limit: usize) -> Result<(Vec<u8>, u64)> {
        self.read_from(disk, path, 0, limit)
    }

    /// Hasta `limit` bytes desde `offset`, y el tamaño del archivo.
    pub fn read_from(
        &self,
        disk: &mut dyn Disk,
        path: &[u8],
        offset: u64,
        limit: usize,
    ) -> Result<(Vec<u8>, u64)> {
        let (folder, name) = self.parent(disk, path)?;
        let set = self.find(disk, &folder, &name)?.ok_or(Error::NotFound)?;
        if set.directory() {
            return Err(Error::IsDirectory);
        }
        let offset = offset.min(set.length());
        let wanted = (limit as u64).min(set.length() - offset) as usize;
        // Se lee desde el sector que contiene `offset`.
        let skip = (offset % SECTOR as u64) as usize;
        let start = offset - skip as u64;
        let end = offset + wanted as u64;
        // Lo que pasa de la longitud válida se lee como ceros.
        let stored = end.min(set.valid()).saturating_sub(start) as usize;
        let mut data = Vec::new();
        data.try_reserve_exact(skip + wanted)
            .map_err(|_| Error::Full)?;
        data.resize(skip + wanted, 0);
        let count = (start + stored as u64).div_ceil(self.cluster_bytes());
        let chain = self.chain(disk, set.first(), set.flags() & CONTIGUOUS != 0, count)?;
        let mut before = start / SECTOR as u64;
        let mut parts = data[..stored].chunks_mut(SECTOR);
        for cluster in chain {
            let first = self.sector_of(cluster)?;
            for sector in first..first + u64::from(self.per_cluster) {
                if before > 0 {
                    before -= 1;
                    continue;
                }
                let Some(part) = parts.next() else {
                    break;
                };
                part.copy_from_slice(&read_sector(disk, sector)?[..part.len()]);
            }
        }
        data.drain(..skip.min(data.len()));
        Ok((data, set.length()))
    }

    /// El sector del mapa de grupos que guarda el bit de `cluster`.
    fn map_sector(&self, disk: &mut dyn Disk, map: u32, index: u32) -> Result<u64> {
        let per_cluster = self.per_cluster * (SECTOR * 8) as u32;
        let chain = self.chain(disk, map, false, u64::from(index / per_cluster) + 1)?;
        let cluster = *chain.last().ok_or(Error::Corrupt)?;
        Ok(self.sector_of(cluster)? + u64::from(index % per_cluster) / (SECTOR as u64 * 8))
    }

    fn mark(&self, disk: &mut dyn Disk, clusters: &[u32], used: bool) -> Result<()> {
        let (map, _) = self.special(disk, BITMAP)?;
        for &cluster in clusters {
            let index = cluster - 2;
            let at = self.map_sector(disk, map, index)?;
            let mut sector = read_sector(disk, at)?;
            let (byte, bit) = ((index / 8) as usize % SECTOR, 1 << (index % 8));
            if (sector[byte] & bit != 0) == used {
                return Err(Error::Corrupt);
            }
            sector[byte] ^= bit;
            write_sector(disk, at, &sector)?;
        }
        Ok(())
    }

    /// Reserva `count` grupos y los encadena en la FAT.
    fn allocate(&self, disk: &mut dyn Disk, count: u64) -> Result<Vec<u32>> {
        if count > u64::from(self.clusters) {
            return Err(Error::Full);
        }
        let (map, _) = self.special(disk, BITMAP)?;
        let mut found = Vec::new();
        let mut loaded = (u64::MAX, [0; SECTOR]);
        for index in 0..self.clusters {
            if found.len() as u64 == count {
                break;
            }
            let first_of_sector = index % (SECTOR * 8) as u32 == 0;
            if first_of_sector || loaded.0 == u64::MAX {
                let at = self.map_sector(disk, map, index)?;
                loaded = (at, read_sector(disk, at)?);
            }
            if loaded.1[(index / 8) as usize % SECTOR] & 1 << (index % 8) == 0 {
                found.push(index + 2);
            }
        }
        if (found.len() as u64) < count {
            return Err(Error::Full);
        }
        self.mark(disk, &found, true)?;
        for (i, &cluster) in found.iter().enumerate() {
            self.link(disk, cluster, found.get(i + 1).copied().unwrap_or(END))?;
        }
        Ok(found)
    }

    fn release(&self, disk: &mut dyn Disk, set: &Set) -> Result<()> {
        if set.first() == 0 {
            return Ok(());
        }
        let contiguous = set.flags() & CONTIGUOUS != 0;
        let count = set.length().div_ceil(self.cluster_bytes());
        let chain = self.chain(disk, set.first(), contiguous, count)?;
        if !contiguous {
            for &cluster in &chain {
                self.link(disk, cluster, 0)?;
            }
        }
        self.mark(disk, &chain, false)
    }

    fn put(&self, disk: &mut dyn Disk, slot: Slot, raw: &[u8]) -> Result<()> {
        let mut sector = read_sector(disk, slot.sector)?;
        sector[slot.offset..slot.offset + ENTRY].copy_from_slice(raw);
        write_sector(disk, slot.sector, &sector)
    }

    fn put_set(&self, disk: &mut dyn Disk, set: &mut Set) -> Result<()> {
        set.seal();
        for (i, &slot) in set.slots.iter().enumerate() {
            self.put(disk, slot, &set.raw[i * ENTRY..][..ENTRY])?;
        }
        Ok(())
    }

    /// `count` entradas libres seguidas; si no las hay, amplía la carpeta.
    fn room(&self, disk: &mut dyn Disk, folder: &mut Folder, count: usize) -> Result<Vec<Slot>> {
        loop {
            let mut run = Vec::new();
            for slot in self.slots(disk, folder)? {
                if read_sector(disk, slot.sector)?[slot.offset] & IN_USE == 0 {
                    run.push(slot);
                    if run.len() == count {
                        return Ok(run);
                    }
                } else {
                    run.clear();
                }
            }
            self.grow(disk, folder)?;
        }
    }

    fn grow(&self, disk: &mut dyn Disk, folder: &mut Folder) -> Result<()> {
        let chain = self.folder_chain(disk, folder)?;
        let added = self.allocate(disk, 1)?[0];
        let first = self.sector_of(added)?;
        for sector in first..first + u64::from(self.per_cluster) {
            write_sector(disk, sector, &[0; SECTOR])?;
        }
        // Una carpeta contigua pasa a encadenarse en la FAT.
        if folder
            .set
            .as_ref()
            .is_some_and(|s| s.flags() & CONTIGUOUS != 0)
        {
            for pair in chain.windows(2) {
                self.link(disk, pair[0], pair[1])?;
            }
        }
        self.link(disk, *chain.last().ok_or(Error::Corrupt)?, added)?;
        if let Some(set) = &mut folder.set {
            let length = (chain.len() as u64 + 1) * self.cluster_bytes();
            set.point(set.flags() & !CONTIGUOUS, folder.first, length);
            self.put_set(disk, set)?;
        }
        Ok(())
    }

    /// Hace `change` con el volumen marcado como sucio. Si falla sin haber
    /// dejado nada a medias, la marca se quita.
    fn change(
        &self,
        disk: &mut dyn Disk,
        change: impl FnOnce(&mut dyn Disk) -> Result<()>,
    ) -> Result<()> {
        let mut boot = read_sector(disk, self.start)?;
        let flags = u16_at(&boot, 106);
        if flags & DIRTY != 0 || self.fats != 1 {
            return Err(Error::ReadOnly);
        }
        boot[106..108].copy_from_slice(&(flags | DIRTY).to_le_bytes());
        write_sector(disk, self.start, &boot)?;
        let done = change(disk);
        if !matches!(done, Err(Error::Disk | Error::Corrupt)) {
            boot[106..108].copy_from_slice(&flags.to_le_bytes());
            // El porcentaje ocupado deja de valer: desconocido.
            boot[112] = 0xFF;
            write_sector(disk, self.start, &boot)?;
        }
        done
    }

    /// Crea o sustituye un archivo. Escribe lo nuevo antes de soltar lo antiguo.
    pub fn write(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<()> {
        let (mut folder, name) = self.parent(disk, path)?;
        let old = self.find(disk, &folder, &name)?;
        if let Some(set) = &old {
            if set.directory() {
                return Err(Error::IsDirectory);
            }
            if set.attributes() & READ_ONLY != 0 {
                return Err(Error::ReadOnly);
            }
        }
        let table = self.upcase(disk)?;
        self.change(disk, |disk| {
            let count = (data.len() as u64).div_ceil(self.cluster_bytes());
            let chain = self.allocate(disk, count)?;
            let mut parts = data.chunks(SECTOR);
            for &cluster in &chain {
                let first = self.sector_of(cluster)?;
                for sector in first..first + u64::from(self.per_cluster) {
                    let Some(part) = parts.next() else {
                        break;
                    };
                    let mut full = [0; SECTOR];
                    full[..part.len()].copy_from_slice(part);
                    write_sector(disk, sector, &full)?;
                }
            }
            let mut set = match &old {
                Some(set) => set.clone(),
                None => new_set(&name, &Self::fold(&table, &name)),
            };
            if old.is_none() {
                match self.room(disk, &mut folder, set.raw.len() / ENTRY) {
                    Ok(slots) => set.slots = slots,
                    Err(error) => {
                        for &cluster in &chain {
                            self.link(disk, cluster, 0)?;
                        }
                        self.mark(disk, &chain, false)?;
                        return Err(error);
                    }
                }
            }
            let first = chain.first().copied().unwrap_or(0);
            set.point(1, first, data.len() as u64);
            self.put_set(disk, &mut set)?;
            match &old {
                Some(old) => self.release(disk, old),
                None => Ok(()),
            }
        })
    }

    /// Escribe `data` a partir del byte `at` de los grupos `chain`.
    fn put_at(
        &self,
        disk: &mut dyn Disk,
        chain: &[u32],
        mut at: u64,
        mut data: &[u8],
    ) -> Result<()> {
        let bytes = self.cluster_bytes();
        while !data.is_empty() {
            let cluster = *chain.get((at / bytes) as usize).ok_or(Error::Corrupt)?;
            let sector = self.sector_of(cluster)? + at % bytes / SECTOR as u64;
            let offset = (at % SECTOR as u64) as usize;
            let part = data.len().min(SECTOR - offset);
            let mut full = [0; SECTOR];
            if part < SECTOR {
                full = read_sector(disk, sector)?;
            }
            full[offset..offset + part].copy_from_slice(&data[..part]);
            write_sector(disk, sector, &full)?;
            data = &data[part..];
            at += part as u64;
        }
        Ok(())
    }

    /// Añade `data` al final sin reescribir lo que ya había; si no existe, lo
    /// crea.
    pub fn append(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<()> {
        let (folder, name) = self.parent(disk, path)?;
        let Some(mut set) = self.find(disk, &folder, &name)? else {
            return self.write(disk, path, data);
        };
        if set.directory() {
            return Err(Error::IsDirectory);
        }
        if set.attributes() & READ_ONLY != 0 {
            return Err(Error::ReadOnly);
        }
        if set.length() == 0 || set.first() == 0 {
            return self.write(disk, path, data);
        }
        self.change(disk, |disk| {
            let bytes = self.cluster_bytes();
            let (length, valid) = (set.length(), set.valid());
            let size = length + data.len() as u64;
            let contiguous = set.flags() & CONTIGUOUS != 0;
            let mut chain = self.chain(disk, set.first(), contiguous, length.div_ceil(bytes))?;
            let added = self.allocate(disk, size.div_ceil(bytes) - chain.len() as u64)?;
            let last = *chain.last().ok_or(Error::Corrupt)?;
            // Si los nuevos siguen a los viejos, el archivo sigue de una pieza.
            let still = contiguous && (last + 1..).zip(&added).all(|(want, &got)| want == got);
            if contiguous && !still && !added.is_empty() {
                for pair in chain.windows(2) {
                    self.link(disk, pair[0], pair[1])?;
                }
            }
            if let Some(&first) = added.first().filter(|_| !still) {
                self.link(disk, last, first)?;
            }
            chain.extend(added);
            // Lo reservado y nunca escrito pasa a ser ceros de verdad.
            let zeros = [0; SECTOR];
            let mut at = valid;
            while at < length {
                let part = (length - at).min(SECTOR as u64);
                self.put_at(disk, &chain, at, &zeros[..part as usize])?;
                at += part;
            }
            self.put_at(disk, &chain, length, data)?;
            set.point(if still { CONTIGUOUS | 1 } else { 1 }, set.first(), size);
            self.put_set(disk, &mut set)
        })
    }
    /// Crea una carpeta vacía de un grupo.
    pub fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        let (mut folder, name) = self.parent(disk, path)?;
        if self.find(disk, &folder, &name)?.is_some() {
            return Err(Error::Exists);
        }
        let table = self.upcase(disk)?;
        self.change(disk, |disk| {
            let chain = self.allocate(disk, 1)?;
            let cluster = chain[0];
            let first = self.sector_of(cluster)?;
            for sector in first..first + u64::from(self.per_cluster) {
                write_sector(disk, sector, &[0; SECTOR])?;
            }
            let mut set = new_set(&name, &Self::fold(&table, &name));
            set.raw[4..6].copy_from_slice(&DIRECTORY.to_le_bytes());
            match self.room(disk, &mut folder, set.raw.len() / ENTRY) {
                Ok(slots) => set.slots = slots,
                Err(error) => {
                    self.link(disk, cluster, 0)?;
                    self.mark(disk, &chain, false)?;
                    return Err(error);
                }
            }
            set.point(1, cluster, self.cluster_bytes());
            self.put_set(disk, &mut set)
        })
    }

    /// Borra una carpeta vacía.
    pub fn rmdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        let (folder, name) = self.parent(disk, path)?;
        let set = self.find(disk, &folder, &name)?.ok_or(Error::NotFound)?;
        if !set.directory() {
            return Err(Error::NotFound);
        }
        let inside = Folder {
            first: set.first(),
            set: Some(set.clone()),
        };
        if !self.sets(disk, &inside)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        self.change(disk, |disk| self.discard(disk, &set))
    }

    /// Marca libres las entradas de `set` y suelta sus grupos.
    fn discard(&self, disk: &mut dyn Disk, set: &Set) -> Result<()> {
        for (i, &slot) in set.slots.iter().enumerate() {
            let mut raw = set.raw[i * ENTRY..][..ENTRY].to_vec();
            raw[0] &= !IN_USE;
            self.put(disk, slot, &raw)?;
        }
        self.release(disk, set)
    }

    pub fn remove(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        let (folder, name) = self.parent(disk, path)?;
        let set = self.find(disk, &folder, &name)?.ok_or(Error::NotFound)?;
        if set.directory() {
            return Err(Error::IsDirectory);
        }
        if set.attributes() & READ_ONLY != 0 {
            return Err(Error::ReadOnly);
        }
        self.change(disk, |disk| self.discard(disk, &set))
    }
}

/// Formatea como exFAT vacío los `sectors` sectores que empiezan en `start`.
pub fn create(disk: &mut dyn Disk, start: u64, sectors: u64) -> Result<()> {
    const FAT_OFFSET: u64 = 128;
    // Grupos de 4 KiB, 32 KiB o 128 KiB según el tamaño.
    let shift: u8 = match sectors {
        0..524_288 => 3,
        524_288..67_108_864 => 6,
        _ => 8,
    };
    let per_cluster = 1_u64 << shift;
    let cluster_bytes = per_cluster as usize * SECTOR;
    let fat_length = ((sectors / per_cluster + 2) * 4).div_ceil(SECTOR as u64);
    let heap = (FAT_OFFSET + fat_length).next_multiple_of(per_cluster);
    let clusters = u32::try_from(sectors.saturating_sub(heap) / per_cluster)
        .unwrap_or(u32::MAX)
        .min(0xFFFF_FFF5);
    let fat_length = u32::try_from(fat_length).map_err(|_| Error::Full)?;
    let bitmap_bytes = u64::from(clusters).div_ceil(8);
    let bitmap = bitmap_bytes.div_ceil(cluster_bytes as u64) as u32;
    let (upcase_at, root) = (2 + bitmap, 3 + bitmap);
    if clusters < bitmap + 3 {
        return Err(Error::Full);
    }
    let sector_of = |cluster: u32| start + heap + u64::from(cluster - 2) * per_cluster;

    let zeros = [0; 8 * SECTOR];
    let zero = |disk: &mut dyn Disk, first: u64, count: u64| -> Result<()> {
        for at in (0..count).step_by(8) {
            let length = (count - at).min(8) as usize * SECTOR;
            write_sector(disk, first + at, &zeros[..length])?;
        }
        Ok(())
    };
    // La FAT y los grupos del mapa, las mayúsculas y la raíz.
    zero(disk, start + FAT_OFFSET, u64::from(fat_length))?;
    zero(disk, sector_of(2), u64::from(bitmap + 2) * per_cluster)?;

    // FAT: el mapa encadenado; mayúsculas y raíz, de un grupo.
    let mut table = [0; SECTOR];
    let used = root + 1;
    for cluster in 0..used.next_multiple_of(128) {
        let value = match cluster {
            0 => 0xFFFF_FFF8,
            1 => END,
            c if c >= used => 0,
            c if c >= 2 && c < 1 + bitmap => c + 1,
            _ => END,
        };
        put32(&mut table, (cluster % 128) as usize * 4, value);
        if cluster % 128 == 127 {
            write_sector(disk, start + FAT_OFFSET + u64::from(cluster / 128), &table)?;
        }
    }
    // Ocupados: el mapa, las mayúsculas y la raíz.
    let taken = bitmap + 2;
    for sector in 0..taken.div_ceil(SECTOR as u32 * 8) {
        let mut map = [0; SECTOR];
        for bit in 0..SECTOR as u32 * 8 {
            if sector * SECTOR as u32 * 8 + bit < taken {
                map[(bit / 8) as usize] |= 1 << (bit % 8);
            }
        }
        write_sector(disk, sector_of(2) + u64::from(sector), &map)?;
    }
    // Mayúsculas, comprimidas: solo cambian de la `a` a la `z`.
    let letters = (u16::from(b'A')..=u16::from(b'Z')).chain([0xFFFF, 0xFF85]);
    let mut upcase = [0; SECTOR];
    let mut length = 0;
    for unit in [0xFFFF, 0x0061].into_iter().chain(letters) {
        upcase[length..length + 2].copy_from_slice(&unit.to_le_bytes());
        length += 2;
    }
    write_sector(disk, sector_of(upcase_at), &upcase)?;
    let sum = |sum: u32, &byte: &u8| sum.rotate_right(1).wrapping_add(u32::from(byte));

    // La raíz: etiqueta, mapa y mayúsculas.
    let mut entries = [0; SECTOR];
    let label = "NANO DATA";
    entries[0] = 0x83;
    entries[1] = label.len() as u8;
    for (i, byte) in label.bytes().enumerate() {
        entries[2 + 2 * i] = byte;
    }
    entries[ENTRY] = BITMAP;
    put32(&mut entries, ENTRY + 20, 2);
    put64(&mut entries, ENTRY + 24, bitmap_bytes);
    entries[2 * ENTRY] = UPCASE;
    put32(
        &mut entries,
        2 * ENTRY + 4,
        upcase[..length].iter().fold(0, sum),
    );
    put32(&mut entries, 2 * ENTRY + 20, upcase_at);
    put64(&mut entries, 2 * ENTRY + 24, length as u64);
    write_sector(disk, sector_of(root), &entries)?;

    // La región de arranque, con su suma, y su copia.
    let mut boot = [0; SECTOR];
    boot[..11].copy_from_slice(b"\xEB\x76\x90EXFAT   ");
    put64(&mut boot, 64, start);
    put64(&mut boot, 72, sectors);
    put32(&mut boot, 80, FAT_OFFSET as u32);
    put32(&mut boot, 84, fat_length);
    put32(&mut boot, 88, u32::try_from(heap).map_err(|_| Error::Full)?);
    put32(&mut boot, 92, clusters);
    put32(&mut boot, 96, root);
    boot[100..104].copy_from_slice(b"NANO");
    boot[104..106].copy_from_slice(&0x0100_u16.to_le_bytes());
    boot[108..113].copy_from_slice(&[9, shift, 1, 0x80, 0xFF]);
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut extended = [0; SECTOR];
    extended[510..].copy_from_slice(&[0x55, 0xAA]);
    let empty = [0; SECTOR];
    let region = |index: u64| match index {
        0 => &boot,
        1..=8 => &extended,
        _ => &empty,
    };
    // La marca de sucio y el porcentaje cambian: no entran en la suma.
    let check = (0..11).fold(0, |total, index| {
        let bytes = region(index).iter().enumerate();
        bytes
            .filter(|&(i, _)| index != 0 || !matches!(i, 106 | 107 | 112))
            .fold(total, |total, (_, b)| sum(total, b))
    });
    let mut checksum = [0; SECTOR];
    for (i, byte) in checksum.iter_mut().enumerate() {
        *byte = check.to_le_bytes()[i % 4];
    }
    for copy in [0, 12] {
        for index in 0..11 {
            write_sector(disk, start + copy + index, region(index))?;
        }
        write_sector(disk, start + copy + 11, &checksum)?;
    }
    Ok(())
}

/// El nombre en UTF-16, si exFAT lo admite.
fn units(name: &[u8]) -> Result<Vec<u16>> {
    let text = core::str::from_utf8(name).map_err(|_| Error::BadName)?;
    let units: Vec<u16> = text.encode_utf16().collect();
    let banned = |c: char| c < ' ' || "\"*/:<>?\\|".contains(c);
    if units.is_empty() || units.len() > 255 || text == "." || text == ".." || text.contains(banned)
    {
        return Err(Error::BadName);
    }
    Ok(units)
}

/// Las entradas de un archivo nuevo, aún sin sitio ni datos.
fn new_set(name: &[u16], folded: &[u16]) -> Set {
    let names = name.len().div_ceil(15);
    let mut raw = vec![0; (2 + names) * ENTRY];
    raw[0] = FILE;
    raw[1] = 1 + names as u8;
    raw[4..6].copy_from_slice(&ARCHIVE.to_le_bytes());
    for at in [8, 12, 16] {
        put32(&mut raw, at, EPOCH);
    }
    raw[ENTRY] = STREAM;
    raw[ENTRY + 3] = name.len() as u8;
    let hash = folded
        .iter()
        .flat_map(|c| c.to_le_bytes())
        .fold(0_u16, |hash, b| {
            hash.rotate_right(1).wrapping_add(u16::from(b))
        });
    raw[ENTRY + 4..ENTRY + 6].copy_from_slice(&hash.to_le_bytes());
    for (i, part) in name.chunks(15).enumerate() {
        let entry = &mut raw[(2 + i) * ENTRY..][..ENTRY];
        entry[0] = NAME;
        for (j, c) in part.iter().enumerate() {
            entry[2 + j * 2..4 + j * 2].copy_from_slice(&c.to_le_bytes());
        }
    }
    Set {
        slots: Vec::new(),
        raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::DiskError;

    struct Image(Vec<u8>);

    impl Disk for Image {
        fn sectors(&self) -> u64 {
            self.0.len() as u64 / 512
        }

        fn read(&mut self, sector: u64, data: &mut [u8]) -> core::result::Result<(), DiskError> {
            let at = sector as usize * 512;
            data.copy_from_slice(self.0.get(at..at + data.len()).ok_or(DiskError)?);
            Ok(())
        }

        fn write(&mut self, sector: u64, data: &[u8]) -> core::result::Result<(), DiskError> {
            let at = sector as usize * 512;
            let room = self.0.get_mut(at..at + data.len()).ok_or(DiskError)?;
            room.copy_from_slice(data);
            Ok(())
        }
    }

    /// Con `NANO_EXFAT_MADE`, deja la imagen para que `fsck.exfat` la revise.
    #[test]
    fn formats_and_keeps_folders() {
        for sectors in [80_000_u64, 600_000] {
            let mut disk = Image(vec![0; (sectors + 8) as usize * 512]);
            create(&mut disk, 8, sectors).unwrap();
            let v = open(&mut disk, 8).expect("volume");
            v.mkdir(&mut disk, b"N").unwrap();
            v.mkdir(&mut disk, b"N/etc").unwrap();
            assert_eq!(v.mkdir(&mut disk, b"n/ETC"), Err(Error::Exists));
            let text: Vec<u8> = (0..100_000).map(|i| i as u8).collect();
            v.write(&mut disk, b"N/etc/passwd", &text).unwrap();
            assert_eq!(v.read(&mut disk, b"N/etc/passwd", 200_000).unwrap().0, text);
            assert_eq!(v.rmdir(&mut disk, b"N/etc"), Err(Error::NotEmpty));
            v.mkdir(&mut disk, b"gone").unwrap();
            v.rmdir(&mut disk, b"gone").unwrap();
            assert_eq!(v.list(&mut disk, b"").unwrap().len(), 1);
            if let Ok(path) = std::env::var("NANO_EXFAT_MADE") {
                std::fs::write(path, &disk.0[8 * 512..]).unwrap();
            }
        }
    }
    /// Con `NANO_EXFAT_IMAGE` apuntando a una imagen que Linux haya llenado con
    /// `seed.txt` y `folder/`, la modifica para que se revise después.
    #[test]
    fn changes_a_real_image() {
        let Ok(path) = std::env::var("NANO_EXFAT_IMAGE") else {
            return;
        };
        let mut disk = Image(std::fs::read(&path).unwrap());
        let v = open(&mut disk, 0).expect("volume");
        assert_eq!(v.read(&mut disk, b"SEED.TXT", 100).unwrap().0, b"seed\n");
        let big: Vec<u8> = (0..60_000).map(|i| i as u8).collect();
        v.write(&mut disk, b"big.bin", &big).unwrap();
        v.write(&mut disk, b"new.txt", b"first\n").unwrap();
        v.write(&mut disk, b"new.txt", b"written by nano\n")
            .unwrap();
        v.write(&mut disk, b"seed.txt", b"").unwrap();
        v.write(
            &mut disk,
            "folder/Ñandú con espacios.txt".as_bytes(),
            b"ok\n",
        )
        .unwrap();
        // Suficientes nombres largos para que las carpetas crezcan.
        for i in 0..80 {
            for folder in ["folder", ""] {
                let name = alloc::format!("{folder}/a-rather-long-file-name-number-{i:03}");
                v.write(&mut disk, name.as_bytes(), b"x").unwrap();
            }
        }
        for i in (0..80).step_by(2) {
            let name = alloc::format!("folder/a-rather-long-file-name-number-{i:03}");
            v.remove(&mut disk, name.as_bytes()).unwrap();
        }
        v.write(&mut disk, b"gone.bin", &big).unwrap();
        v.remove(&mut disk, b"gone.bin").unwrap();
        v.remove(&mut disk, b"linux.bin").unwrap();
        assert_eq!(v.read(&mut disk, b"big.bin", 70_000).unwrap().0, big);
        // Trozos desde cualquier posición, también más allá del final.
        for at in [0, 1, 511, 512, 4097, 33_000, 59_999, 60_000, 70_000] {
            let from = at.min(big.len());
            let want = &big[from..(from + 5000).min(big.len())];
            let (got, _) = v.read_from(&mut disk, b"big.bin", at as u64, 5000).unwrap();
            assert_eq!(got, want, "desde {at}");
        }
        assert_eq!(v.list(&mut disk, b"folder").unwrap().len(), 41);
        std::fs::write(&path, disk.0).unwrap();
    }
}
