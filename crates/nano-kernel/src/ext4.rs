//! ext2, ext3 y ext4 sobre un [`Disk`]: listar, leer, escribir y borrar.
//!
//! No escribe en el diario. Por eso se niega a escribir si el volumen quedó sin
//! cerrar o usa algo que no sabe mantener íntegro; leer sigue siendo posible.

use crate::install::Disk;
use alloc::{string::String, vec, vec::Vec};

const ROOT: u32 = 2;
const MAGIC: u16 = 0xEF53;

const FILETYPE: u32 = 0x2;
const RECOVER: u32 = 0x4;
const EXTENTS: u32 = 0x40;
const WIDE: u32 = 0x80;
const FLEX_BG: u32 = 0x200;
const CSUM_SEED: u32 = 0x2000;
const LARGE_DIR: u32 = 0x4000;
/// Lo que hace falta entender para leer.
const READABLE: u32 = FILETYPE | RECOVER | EXTENTS | WIDE | FLEX_BG | CSUM_SEED | LARGE_DIR;
const METADATA_CSUM: u32 = 0x400;
/// `sparse_super`, `large_file`, `huge_file`, `dir_nlink`, `extra_isize` y
/// `metadata_csum`: con cualquier otro no se escribe.
const WRITABLE_RO: u32 = 0x1 | 0x2 | 0x8 | 0x20 | 0x40 | METADATA_CSUM;

const INDEXED: u32 = 0x1000;
const IMMUTABLE: u32 = 0x10;
const APPEND_ONLY: u32 = 0x20;
const ENCRYPTED: u32 = 0x800;
const EXTENT_FLAG: u32 = 0x8_0000;
const INLINE: u32 = 0x1000_0000;

const INODE_UNINIT: u16 = 1;
const BLOCK_UNINIT: u16 = 2;

const TYPE_MASK: u16 = 0xF000;
const DIRECTORY: u16 = 0x4000;
const REGULAR: u16 = 0x8000;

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
    /// El volumen o el archivo no se pueden modificar sin riesgo.
    ReadOnly,
}

type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Volume {
    start: u64,
    block: usize,
    blocks: u64,
    first_data: u64,
    blocks_per_group: u32,
    inodes: u32,
    inodes_per_group: u32,
    inode_size: usize,
    first_inode: u32,
    descriptor: usize,
    incompat: u32,
    ro_compat: u32,
    seed: u32,
    dirty: bool,
}

pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: u64,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from(u16_at(data, at)) | u32::from(u16_at(data, at + 2)) << 16
}

fn put16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// CRC32C tal como lo usa ext4: sin inversión final.
fn crc32c(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ (0x82F6_3B78 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    crc
}

fn superblock(disk: &mut dyn Disk, start: u64) -> Result<[u8; 1024]> {
    let mut data = [0; 1024];
    disk.read(start + 2, &mut data).map_err(|_| Error::Disk)?;
    Ok(data)
}

/// El volumen que empieza en el sector `start`, si es ext y se sabe leer.
pub fn open(disk: &mut dyn Disk, start: u64) -> Option<Volume> {
    if start + 4 > disk.sectors() {
        return None;
    }
    let s = superblock(disk, start).ok()?;
    let log = u32_at(&s, 24);
    let incompat = u32_at(&s, 96);
    if u16_at(&s, 56) != MAGIC || log > 2 || incompat & !READABLE != 0 {
        return None;
    }
    let revision = u32_at(&s, 76);
    let wide = incompat & WIDE != 0;
    let ro_compat = u32_at(&s, 100);
    let volume = Volume {
        start,
        block: 1024 << log,
        blocks: u64::from(u32_at(&s, 4))
            | if wide {
                u64::from(u32_at(&s, 336)) << 32
            } else {
                0
            },
        first_data: u64::from(u32_at(&s, 20)),
        blocks_per_group: u32_at(&s, 32),
        inodes: u32_at(&s, 0),
        inodes_per_group: u32_at(&s, 40),
        inode_size: if revision == 0 {
            128
        } else {
            usize::from(u16_at(&s, 88))
        },
        first_inode: if revision == 0 { 11 } else { u32_at(&s, 84) },
        descriptor: if wide {
            usize::from(u16_at(&s, 254))
        } else {
            32
        },
        incompat,
        ro_compat,
        seed: if incompat & CSUM_SEED != 0 {
            u32_at(&s, 0x270)
        } else {
            crc32c(!0, &s[104..120])
        },
        // Sin marca de cierre limpio, o con errores anotados.
        dirty: u16_at(&s, 58) != 1,
    };
    let fits = volume.inode_size >= 128
        && volume.inode_size <= volume.block
        && volume.inode_size.is_power_of_two()
        && volume.descriptor >= 32
        && volume.descriptor <= volume.block
        && volume.descriptor.is_power_of_two()
        && volume.blocks_per_group > 0
        && volume.blocks_per_group as usize <= volume.block * 8
        && volume.inodes_per_group > 0
        && volume.inodes_per_group as usize <= volume.block * 8
        && volume.first_data < volume.blocks
        && start + volume.blocks * (volume.block as u64 / 512) <= disk.sectors();
    fits.then_some(volume)
}

/// Los grupos que llevan copia del superbloque: 0, 1 y potencias de 3, 5 y 7.
fn has_copy(group: u64) -> bool {
    group <= 1
        || [3_u64, 5, 7].iter().any(|&base| {
            let mut n = base;
            while n < group {
                n *= base;
            }
            n == group
        })
}

fn zero(disk: &mut dyn Disk, mut sector: u64, mut count: u64) -> Result<()> {
    let zeros = vec![0; 64 * 1024];
    while count > 0 {
        let part = count.min(128);
        disk.write(sector, &zeros[..part as usize * 512])
            .map_err(|_| Error::Disk)?;
        sector += part;
        count -= part;
    }
    Ok(())
}

/// Formatea como ext4, sin diario ni sumas, los `sectors` desde `start`.
/// Con bloques de 4 KiB y números de 32 bits llega a 16 TiB.
pub fn create(disk: &mut dyn Disk, start: u64, sectors: u64) -> Result<()> {
    const BLOCK: usize = 4096;
    const SECTORS: u64 = 8;
    const PER_GROUP: u64 = 32768;
    const INODE: u64 = 256;
    let mut blocks = (sectors / SECTORS).min(u64::from(u32::MAX));
    if blocks < 512 {
        return Err(Error::Full);
    }
    let mut groups = blocks.div_ceil(PER_GROUP);
    // Unos dos millones de inodos como mucho: las tablas se escriben enteras.
    let inodes_per_group = ((1 << 21) / groups).min(blocks / 4).clamp(16, 8192) & !15;
    let table = inodes_per_group * INODE / BLOCK as u64;
    let descriptors = |groups: u64| (groups * 32).div_ceil(BLOCK as u64);
    let overhead = |group: u64, groups: u64| {
        let copy = if has_copy(group) {
            1 + descriptors(groups)
        } else {
            0
        };
        copy + 2 + table
    };
    // Un último grupo sin sitio para sus propias tablas se descarta.
    if blocks - (groups - 1) * PER_GROUP < overhead(groups - 1, groups) + 16 {
        groups -= 1;
        blocks = groups * PER_GROUP;
    }
    if groups == 0 || blocks < overhead(0, groups) + 16 {
        return Err(Error::Full);
    }
    // Fuera cualquier sector de arranque de un formato anterior.
    zero(disk, start, SECTORS)?;

    let mut list = vec![0; (descriptors(groups) as usize) * BLOCK];
    let mut free_blocks = 0;
    for group in 0..groups {
        let first = group * PER_GROUP;
        let size = (blocks - first).min(PER_GROUP);
        let used = overhead(group, groups);
        let bitmap = first + used - table - 2;
        let inodes = bitmap + 2;
        let taken = if group == 0 { 10 } else { 0 };
        let entry = &mut list[group as usize * 32..][..32];
        put32(entry, 0, bitmap as u32);
        put32(entry, 4, bitmap as u32 + 1);
        put32(entry, 8, inodes as u32);
        put16(entry, 12, (size - used) as u16);
        put16(entry, 14, (inodes_per_group - taken) as u16);
        free_blocks += size - used;

        // Ocupados: las tablas y lo que sobra del final del grupo.
        let mut map = vec![0_u8; BLOCK];
        for bit in (0..used).chain(size..PER_GROUP) {
            map[bit as usize / 8] |= 1 << (bit % 8);
        }
        disk.write(start + bitmap * SECTORS, &map)
            .map_err(|_| Error::Disk)?;
        let mut map = vec![0_u8; BLOCK];
        for bit in (0..taken).chain(inodes_per_group..BLOCK as u64 * 8) {
            map[bit as usize / 8] |= 1 << (bit % 8);
        }
        disk.write(start + (bitmap + 1) * SECTORS, &map)
            .map_err(|_| Error::Disk)?;
        zero(disk, start + inodes * SECTORS, table * SECTORS)?;
    }

    let mut s = [0; 1024];
    let total = inodes_per_group * groups;
    put32(&mut s, 0, total as u32);
    put32(&mut s, 4, blocks as u32);
    put32(&mut s, 12, free_blocks as u32);
    put32(&mut s, 16, (total - 10) as u32);
    put32(&mut s, 24, 2); // bloques de 4 KiB
    put32(&mut s, 28, 2);
    put32(&mut s, 32, PER_GROUP as u32);
    put32(&mut s, 36, PER_GROUP as u32);
    put32(&mut s, 40, inodes_per_group as u32);
    // Sin reloj: una fecha fija.
    for at in [44, 48, 64] {
        put32(&mut s, at, 1_767_225_600);
    }
    put16(&mut s, 54, 0xFFFF);
    put16(&mut s, 56, MAGIC);
    put16(&mut s, 58, 1); // cerrado limpio
    put16(&mut s, 60, 1);
    put32(&mut s, 76, 1);
    put32(&mut s, 84, 11);
    put16(&mut s, 88, INODE as u16);
    put32(&mut s, 96, FILETYPE | EXTENTS);
    put32(&mut s, 100, 0x3); // copias repartidas y archivos grandes
    let mut id = [0; 16];
    id[..8].copy_from_slice(&(start ^ 0x4E61_6E6F_4F53_0000).to_le_bytes());
    id[8..].copy_from_slice(&blocks.to_le_bytes());
    s[104..120].copy_from_slice(&id);
    s[120..129].copy_from_slice(b"NANO DATA");
    put16(&mut s, 0x15C, 32);
    put16(&mut s, 0x15E, 32);

    for group in (0..groups).filter(|&g| has_copy(g)) {
        let at = start + group * PER_GROUP * SECTORS;
        put16(&mut s, 90, group as u16);
        let mut first = vec![0; BLOCK];
        let offset = if group == 0 { 1024 } else { 0 };
        first[offset..offset + 1024].copy_from_slice(&s);
        disk.write(at, &first).map_err(|_| Error::Disk)?;
        disk.write(at + SECTORS, &list).map_err(|_| Error::Disk)?;
    }

    // La raíz y `lost+found`, con el propio controlador.
    let volume = open(disk, start).ok_or(Error::Corrupt)?;
    let mut root = Inode {
        number: ROOT,
        data: vec![0; volume.inode_size],
    };
    put16(&mut root.data, 128, 32);
    volume.make_directory(disk, &mut root, ROOT)?;
    volume.folders(disk, ROOT, 1)?;
    volume.mkdir(disk, b"lost+found")
}
/// Un inodo leído, con su número.
struct Inode {
    number: u32,
    data: Vec<u8>,
}

impl Inode {
    fn mode(&self) -> u16 {
        u16_at(&self.data, 0)
    }

    fn directory(&self) -> bool {
        self.mode() & TYPE_MASK == DIRECTORY
    }

    fn regular(&self) -> bool {
        self.mode() & TYPE_MASK == REGULAR
    }

    fn flags(&self) -> u32 {
        u32_at(&self.data, 32)
    }

    fn size(&self) -> u64 {
        u64::from(u32_at(&self.data, 4)) | u64::from(u32_at(&self.data, 108)) << 32
    }

    fn set_size(&mut self, size: u64) {
        put32(&mut self.data, 4, size as u32);
        put32(&mut self.data, 108, (size >> 32) as u32);
    }

    /// Cuenta los bloques que ocupa, en sectores de 512.
    fn add_sectors(&mut self, sectors: u32) {
        let total = u32_at(&self.data, 28) + sectors;
        put32(&mut self.data, 28, total);
    }
}

/// Los bloques de un archivo en orden y los que solo guardan el índice.
#[derive(Default)]
struct Map {
    data: Vec<(u64, u64)>,
    index: Vec<u64>,
}

impl Volume {
    pub fn kind(&self) -> &'static str {
        if self.incompat & (EXTENTS | WIDE) != 0 {
            "ext4"
        } else {
            "ext2"
        }
    }

    pub fn bytes(&self) -> u64 {
        self.blocks * self.block as u64
    }

    fn checksums(&self) -> bool {
        self.ro_compat & METADATA_CSUM != 0
    }

    fn groups(&self) -> u32 {
        (self.blocks - self.first_data).div_ceil(u64::from(self.blocks_per_group)) as u32
    }

    fn read_block(&self, disk: &mut dyn Disk, block: u64) -> Result<Vec<u8>> {
        if block >= self.blocks {
            return Err(Error::Corrupt);
        }
        let mut data = vec![0; self.block];
        let sector = self.start + block * (self.block as u64 / 512);
        disk.read(sector, &mut data).map_err(|_| Error::Disk)?;
        Ok(data)
    }

    fn write_block(&self, disk: &mut dyn Disk, block: u64, data: &[u8]) -> Result<()> {
        // El bloque del superbloque nunca es de datos.
        if block >= self.blocks || block <= self.first_data {
            return Err(Error::Corrupt);
        }
        let sector = self.start + block * (self.block as u64 / 512);
        disk.write(sector, data).map_err(|_| Error::Disk)
    }

    /// El bloque de la tabla de descriptores y el desplazamiento de `group`.
    fn descriptor_at(&self, group: u32) -> (u64, usize) {
        let at = group as usize * self.descriptor;
        (
            self.first_data + 1 + (at / self.block) as u64,
            at % self.block,
        )
    }

    fn group(&self, disk: &mut dyn Disk, group: u32) -> Result<Vec<u8>> {
        if group >= self.groups() {
            return Err(Error::Corrupt);
        }
        let (block, at) = self.descriptor_at(group);
        Ok(self.read_block(disk, block)?[at..at + self.descriptor].to_vec())
    }

    fn put_group(&self, disk: &mut dyn Disk, group: u32, descriptor: &mut [u8]) -> Result<()> {
        if self.checksums() {
            put16(descriptor, 30, 0);
            let crc = crc32c(self.seed, &group.to_le_bytes());
            let crc = crc32c(crc, descriptor);
            put16(descriptor, 30, crc as u16);
        }
        let (block, at) = self.descriptor_at(group);
        let mut data = self.read_block(disk, block)?;
        data[at..at + self.descriptor].copy_from_slice(descriptor);
        self.write_block(disk, block, &data)
    }

    /// Un campo de 32 bits en `low`, con su mitad alta en `high` si la hay.
    fn wide_block(&self, descriptor: &[u8], low: usize, high: usize) -> u64 {
        let high = if self.descriptor >= 64 {
            u64::from(u32_at(descriptor, high)) << 32
        } else {
            0
        };
        u64::from(u32_at(descriptor, low)) | high
    }

    /// Suma `change` a un contador de 16 bits de `low` y 16 más en `high`.
    fn count(&self, descriptor: &mut [u8], low: usize, high: usize, change: i64) {
        let wide = self.descriptor >= 64;
        let mut value = i64::from(u16_at(descriptor, low));
        if wide {
            value |= i64::from(u16_at(descriptor, high)) << 16;
        }
        let value = (value + change).max(0) as u32;
        put16(descriptor, low, value as u16);
        if wide {
            put16(descriptor, high, (value >> 16) as u16);
        }
    }

    /// Cambia los totales del superbloque.
    fn totals(&self, disk: &mut dyn Disk, blocks: i64, inodes: i64) -> Result<()> {
        let mut s = superblock(disk, self.start)?;
        let wide = self.incompat & WIDE != 0;
        let mut free = u64::from(u32_at(&s, 12));
        if wide {
            free |= u64::from(u32_at(&s, 344)) << 32;
        }
        let free = free.saturating_add_signed(blocks);
        put32(&mut s, 12, free as u32);
        if wide {
            put32(&mut s, 344, (free >> 32) as u32);
        }
        let spare = i64::from(u32_at(&s, 16)) + inodes;
        put32(&mut s, 16, spare.max(0) as u32);
        if self.checksums() {
            let crc = crc32c(!0, &s[..0x3FC]);
            put32(&mut s, 0x3FC, crc);
        }
        disk.write(self.start + 2, &s).map_err(|_| Error::Disk)
    }

    /// Guarda el mapa de bits de un grupo con su suma.
    fn put_bitmap(
        &self,
        disk: &mut dyn Disk,
        descriptor: &mut [u8],
        bitmap: &[u8],
        inodes: bool,
    ) -> Result<()> {
        let (low, high, at, bits, sum_low, sum_high, needs) = if inodes {
            (4, 36, 26, self.inodes_per_group, 26, 58, 60)
        } else {
            (0, 32, 24, self.blocks_per_group, 24, 56, 58)
        };
        debug_assert_eq!(at, sum_low);
        if self.checksums() {
            let crc = crc32c(self.seed, &bitmap[..bits as usize / 8]);
            put16(descriptor, sum_low, crc as u16);
            if self.descriptor >= needs {
                put16(descriptor, sum_high, (crc >> 16) as u16);
            }
        }
        let block = self.wide_block(descriptor, low, high);
        self.write_block(disk, block, bitmap)
    }

    /// Reserva `count` bloques y los devuelve en orden.
    fn allocate(&self, disk: &mut dyn Disk, count: usize) -> Result<Vec<u64>> {
        let mut found = Vec::new();
        let mut plan = Vec::new();
        for group in 0..self.groups() {
            if found.len() == count {
                break;
            }
            let descriptor = self.group(disk, group)?;
            // Los grupos sin inicializar se dejan como están.
            if u16_at(&descriptor, 18) & BLOCK_UNINIT != 0 {
                continue;
            }
            let block = self.wide_block(&descriptor, 0, 32);
            let mut bitmap = self.read_block(disk, block)?;
            let first = self.first_data + u64::from(group) * u64::from(self.blocks_per_group);
            let size = (self.blocks - first).min(u64::from(self.blocks_per_group)) as usize;
            let before = found.len();
            for bit in 0..size {
                if found.len() == count {
                    break;
                }
                if bitmap[bit / 8] & 1 << (bit % 8) == 0 {
                    bitmap[bit / 8] |= 1 << (bit % 8);
                    found.push(first + bit as u64);
                }
            }
            if found.len() > before {
                plan.push((group, descriptor, bitmap, found.len() - before));
            }
        }
        // Nada se escribe hasta saber que caben todos.
        if found.len() < count {
            return Err(Error::Full);
        }
        for (group, mut descriptor, bitmap, taken) in plan {
            self.put_bitmap(disk, &mut descriptor, &bitmap, false)?;
            self.count(&mut descriptor, 12, 44, -(taken as i64));
            self.put_group(disk, group, &mut descriptor)?;
        }
        self.totals(disk, -(count as i64), 0)?;
        Ok(found)
    }

    fn release(&self, disk: &mut dyn Disk, blocks: &[u64]) -> Result<()> {
        for &block in blocks {
            if block <= self.first_data || block >= self.blocks {
                return Err(Error::Corrupt);
            }
            let offset = block - self.first_data;
            let group = (offset / u64::from(self.blocks_per_group)) as u32;
            let bit = (offset % u64::from(self.blocks_per_group)) as usize;
            let mut descriptor = self.group(disk, group)?;
            let at = self.wide_block(&descriptor, 0, 32);
            let mut bitmap = self.read_block(disk, at)?;
            if bitmap[bit / 8] & 1 << (bit % 8) == 0 {
                return Err(Error::Corrupt);
            }
            bitmap[bit / 8] &= !(1 << (bit % 8));
            self.put_bitmap(disk, &mut descriptor, &bitmap, false)?;
            self.count(&mut descriptor, 12, 44, 1);
            self.put_group(disk, group, &mut descriptor)?;
        }
        self.totals(disk, blocks.len() as i64, 0)
    }

    /// El bloque de la tabla y el desplazamiento del inodo `number`.
    fn inode_at(&self, disk: &mut dyn Disk, number: u32) -> Result<(u64, usize)> {
        if number == 0 || number > self.inodes {
            return Err(Error::Corrupt);
        }
        let index = (number - 1) % self.inodes_per_group;
        let descriptor = self.group(disk, (number - 1) / self.inodes_per_group)?;
        let table = self.wide_block(&descriptor, 8, 40);
        let at = index as usize * self.inode_size;
        Ok((table + (at / self.block) as u64, at % self.block))
    }

    fn inode(&self, disk: &mut dyn Disk, number: u32) -> Result<Inode> {
        let (block, at) = self.inode_at(disk, number)?;
        let data = self.read_block(disk, block)?[at..at + self.inode_size].to_vec();
        Ok(Inode { number, data })
    }

    /// La semilla de las sumas de un inodo y de los bloques que son suyos.
    fn inode_seed(&self, inode: &Inode) -> u32 {
        let crc = crc32c(self.seed, &inode.number.to_le_bytes());
        crc32c(crc, &inode.data[100..104])
    }

    fn put_inode(&self, disk: &mut dyn Disk, inode: &mut Inode) -> Result<()> {
        if self.checksums() {
            let high = self.inode_size > 128 && u16_at(&inode.data, 128) >= 4;
            put16(&mut inode.data, 0x7C, 0);
            if high {
                put16(&mut inode.data, 0x82, 0);
            }
            let crc = crc32c(self.inode_seed(inode), &inode.data);
            put16(&mut inode.data, 0x7C, crc as u16);
            if high {
                put16(&mut inode.data, 0x82, (crc >> 16) as u16);
            }
        }
        let (block, at) = self.inode_at(disk, inode.number)?;
        let mut data = self.read_block(disk, block)?;
        data[at..at + self.inode_size].copy_from_slice(&inode.data);
        self.write_block(disk, block, &data)
    }

    /// Los bloques del archivo, hasta `limit`. Un hueco es el bloque 0.
    fn map(&self, disk: &mut dyn Disk, inode: &Inode, limit: u64) -> Result<Map> {
        let mut map = Map::default();
        if inode.flags() & EXTENT_FLAG != 0 {
            self.walk(disk, &inode.data[40..100], limit, 0, &mut map)?;
        } else {
            let mut logical = 0;
            for slot in 0..15 {
                if logical >= limit {
                    break;
                }
                let block = u64::from(u32_at(&inode.data, 40 + slot * 4));
                self.indirect(
                    disk,
                    block,
                    slot.saturating_sub(11),
                    &mut logical,
                    limit,
                    &mut map,
                )?;
            }
        }
        Ok(map)
    }

    fn walk(
        &self,
        disk: &mut dyn Disk,
        node: &[u8],
        limit: u64,
        level: u32,
        map: &mut Map,
    ) -> Result<()> {
        let entries = usize::from(u16_at(node, 2));
        let depth = u16_at(node, 6);
        if u16_at(node, 0) != 0xF30A || 12 + entries * 12 > node.len() || level > 5 {
            return Err(Error::Corrupt);
        }
        for entry in node[12..12 + entries * 12].as_chunks::<12>().0 {
            let logical = u64::from(u32_at(entry, 0));
            if depth > 0 {
                let child = u64::from(u32_at(entry, 4)) | u64::from(u16_at(entry, 8)) << 32;
                map.index.push(child);
                let data = self.read_block(disk, child)?;
                self.walk(disk, &data, limit, level + 1, map)?;
                continue;
            }
            // Por encima de 32768, reservado pero sin escribir: se lee como ceros.
            let raw = u16_at(entry, 4);
            let (length, written) = match raw > 32768 {
                true => (raw - 32768, false),
                false => (raw, true),
            };
            let first = u64::from(u32_at(entry, 8)) | u64::from(u16_at(entry, 6)) << 32;
            for i in 0..u64::from(length) {
                let physical = first + i;
                if logical + i < limit || limit == u64::MAX {
                    map.data
                        .push((logical + i, if written { physical } else { 0 }));
                    if !written {
                        map.index.push(physical);
                    }
                }
            }
        }
        Ok(())
    }

    fn indirect(
        &self,
        disk: &mut dyn Disk,
        block: u64,
        depth: usize,
        logical: &mut u64,
        limit: u64,
        map: &mut Map,
    ) -> Result<()> {
        let each = (self.block / 4) as u64;
        let span = each.pow(depth as u32);
        if block == 0 {
            *logical += span;
            return Ok(());
        }
        if depth == 0 {
            map.data.push((*logical, block));
            *logical += 1;
            return Ok(());
        }
        map.index.push(block);
        let data = self.read_block(disk, block)?;
        for child in data.as_chunks::<4>().0 {
            if *logical >= limit {
                break;
            }
            let child = u64::from(u32::from_le_bytes(*child));
            self.indirect(disk, child, depth - 1, logical, limit, map)?;
        }
        Ok(())
    }

    /// Las entradas de un bloque de directorio: desplazamiento, inodo y nombre.
    fn records<'a>(&self, block: &'a [u8]) -> Result<Vec<(usize, u32, &'a [u8])>> {
        let mut records = Vec::new();
        let mut at = 0;
        while at + 8 <= block.len() {
            let length = usize::from(u16_at(block, at + 4));
            let name = usize::from(block[at + 6]);
            if length < 8 || length % 4 != 0 || at + length > block.len() || 8 + name > length {
                return Err(Error::Corrupt);
            }
            records.push((at, u32_at(block, at), &block[at + 8..at + 8 + name]));
            at += length;
        }
        Ok(records)
    }

    fn directory_blocks(&self, disk: &mut dyn Disk, inode: &Inode) -> Result<Vec<u64>> {
        if inode.flags() & (ENCRYPTED | INLINE) != 0 {
            return Err(Error::ReadOnly);
        }
        let blocks = inode.size() / self.block as u64;
        let map = self.map(disk, inode, blocks)?;
        Ok(map
            .data
            .iter()
            .map(|&(_, p)| p)
            .filter(|&p| p != 0)
            .collect())
    }

    fn find(&self, disk: &mut dyn Disk, directory: &Inode, name: &[u8]) -> Result<Option<u32>> {
        for block in self.directory_blocks(disk, directory)? {
            let data = self.read_block(disk, block)?;
            let found = self
                .records(&data)?
                .into_iter()
                .find(|&(_, inode, n)| inode != 0 && n == name);
            if let Some((_, inode, _)) = found {
                return Ok(Some(inode));
            }
        }
        Ok(None)
    }

    fn lookup(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Inode> {
        let mut inode = self.inode(disk, ROOT)?;
        for part in path.split(|&b| b == b'/').filter(|p| !p.is_empty()) {
            if !inode.directory() {
                return Err(Error::NotFound);
            }
            let number = self.find(disk, &inode, part)?.ok_or(Error::NotFound)?;
            inode = self.inode(disk, number)?;
        }
        Ok(inode)
    }

    pub fn list(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Vec<Entry>> {
        let directory = self.lookup(disk, path)?;
        if !directory.directory() {
            return Err(Error::NotFound);
        }
        let mut entries = Vec::new();
        for block in self.directory_blocks(disk, &directory)? {
            let data = self.read_block(disk, block)?;
            for (_, number, name) in self.records(&data)? {
                if number == 0 || name == b"." || name == b".." {
                    continue;
                }
                let inode = self.inode(disk, number)?;
                entries.push(Entry {
                    name: String::from_utf8_lossy(name).into_owned(),
                    directory: inode.directory(),
                    size: inode.size(),
                });
            }
        }
        Ok(entries)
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
        let inode = self.lookup(disk, path)?;
        if inode.directory() {
            return Err(Error::IsDirectory);
        }
        if !inode.regular() || inode.flags() & (ENCRYPTED | INLINE) != 0 {
            return Err(Error::NotFound);
        }
        let offset = offset.min(inode.size());
        let wanted = (limit as u64).min(inode.size() - offset) as usize;
        // Se lee desde el bloque que contiene `offset`.
        let first = offset / self.block as u64;
        let skip = (offset % self.block as u64) as usize;
        let length = skip + wanted;
        let mut data = Vec::new();
        data.try_reserve_exact(length).map_err(|_| Error::Full)?;
        data.resize(length, 0);
        let blocks = first + length.div_ceil(self.block) as u64;
        for (logical, physical) in self.map(disk, &inode, blocks)?.data {
            let Some(at) = logical.checked_sub(first) else {
                continue;
            };
            let at = at as usize * self.block;
            if physical != 0 && at < length {
                let block = self.read_block(disk, physical)?;
                let part = self.block.min(length - at);
                data[at..at + part].copy_from_slice(&block[..part]);
            }
        }
        data.drain(..skip.min(data.len()));
        Ok((data, inode.size()))
    }

    /// Se niega a tocar lo que no sabe dejar íntegro.
    fn writable(&self) -> Result<()> {
        let unsupported = self.ro_compat & !WRITABLE_RO != 0;
        match unsupported || self.dirty || self.incompat & RECOVER != 0 {
            true => Err(Error::ReadOnly),
            false => Ok(()),
        }
    }

    /// El directorio que contiene `path` y el nombre en él.
    fn parent<'a>(&self, disk: &mut dyn Disk, path: &'a [u8]) -> Result<(Inode, &'a [u8])> {
        let cut = path.iter().rposition(|&b| b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        if name.is_empty() || name.len() > 255 || name == b"." || name == b".." || name.contains(&0)
        {
            return Err(Error::BadName);
        }
        let folder = self.lookup(disk, folder)?;
        if !folder.directory() {
            return Err(Error::NotFound);
        }
        Ok((folder, name))
    }

    /// Deja el nodo raíz del árbol, dentro del inodo, con `entries`.
    fn set_root(inode: &mut Inode, depth: u16, entries: &[[u8; 12]]) {
        let root = &mut inode.data[40..100];
        root.fill(0);
        put16(root, 0, 0xF30A);
        put16(root, 2, entries.len() as u16);
        put16(root, 4, 4);
        put16(root, 6, depth);
        for (slot, entry) in root[12..].as_chunks_mut::<12>().0.iter_mut().zip(entries) {
            *slot = *entry;
        }
        let flags = inode.flags() | EXTENT_FLAG;
        put32(&mut inode.data, 32, flags);
    }

    fn extent((logical, physical, length): (u64, u64, u64)) -> [u8; 12] {
        let mut entry = [0; 12];
        put32(&mut entry, 0, logical as u32);
        put16(&mut entry, 4, length as u16);
        put16(&mut entry, 6, (physical >> 32) as u16);
        put32(&mut entry, 8, physical as u32);
        entry
    }

    /// Anota en `inode` los bloques `(lógico, físico)` del archivo, en orden.
    /// Devuelve cuántos bloques de índice ha tenido que reservar.
    fn set_blocks(
        &self,
        disk: &mut dyn Disk,
        inode: &mut Inode,
        blocks: &[(u64, u64)],
    ) -> Result<usize> {
        if inode.flags() & EXTENT_FLAG != 0 {
            self.set_extents(disk, inode, blocks)
        } else {
            self.set_pointers(disk, inode, blocks)
        }
    }

    /// Hasta cuatro tramos caben en el inodo; con más, en hojas aparte.
    fn set_extents(
        &self,
        disk: &mut dyn Disk,
        inode: &mut Inode,
        blocks: &[(u64, u64)],
    ) -> Result<usize> {
        let runs = Self::runs(blocks);
        if runs.len() <= 4 {
            let entries: Vec<_> = runs.into_iter().map(Self::extent).collect();
            Self::set_root(inode, 0, &entries);
            return Ok(0);
        }
        let each = (self.block - 12) / 12;
        if runs.len() > 4 * each {
            return Err(Error::Full);
        }
        let leaves = self.allocate(disk, runs.len().div_ceil(each))?;
        let mut index = Vec::new();
        for (part, &leaf) in runs.chunks(each).zip(&leaves) {
            let mut data = vec![0; self.block];
            put16(&mut data, 0, 0xF30A);
            put16(&mut data, 2, part.len() as u16);
            put16(&mut data, 4, each as u16);
            for (i, &run) in part.iter().enumerate() {
                data[12 + i * 12..24 + i * 12].copy_from_slice(&Self::extent(run));
            }
            if self.checksums() {
                let tail = 12 + each * 12;
                let crc = crc32c(self.inode_seed(inode), &data[..tail]);
                put32(&mut data, tail, crc);
            }
            self.write_block(disk, leaf, &data)?;
            let mut entry = [0; 12];
            put32(&mut entry, 0, part[0].0 as u32);
            put32(&mut entry, 4, leaf as u32);
            put16(&mut entry, 8, (leaf >> 32) as u16);
            index.push(entry);
        }
        Self::set_root(inode, 1, &index);
        Ok(leaves.len())
    }

    /// ext2 y ext3: doce punteros directos, uno indirecto y uno doble.
    fn set_pointers(
        &self,
        disk: &mut dyn Disk,
        inode: &mut Inode,
        blocks: &[(u64, u64)],
    ) -> Result<usize> {
        let each = self.block / 4;
        let count = blocks
            .last()
            .map_or(0, |&(logical, _)| logical as usize + 1);
        if count > 12 + each + each * each {
            return Err(Error::Full);
        }
        let mut pointers = vec![0_u32; count];
        for &(logical, physical) in blocks {
            pointers[logical as usize] = u32::try_from(physical).map_err(|_| Error::Full)?;
        }
        let (direct, rest) = pointers.split_at(count.min(12));
        let (single, double) = rest.split_at(rest.len().min(each));
        let leaves = double.len().div_ceil(each);
        let needed = usize::from(!single.is_empty()) + usize::from(leaves > 0) + leaves;
        let mut index = self.allocate(disk, needed)?.into_iter();
        inode.data[40..100].fill(0);
        for (i, &block) in direct.iter().enumerate() {
            put32(&mut inode.data, 40 + i * 4, block);
        }
        let table = |disk: &mut dyn Disk, at: u64, list: &[u32]| {
            let mut data = vec![0; self.block];
            for (i, &block) in list.iter().enumerate() {
                put32(&mut data, i * 4, block);
            }
            self.write_block(disk, at, &data)
        };
        if !single.is_empty() {
            let at = index.next().ok_or(Error::Full)?;
            table(disk, at, single)?;
            put32(&mut inode.data, 88, at as u32);
        }
        if leaves > 0 {
            let top = index.next().ok_or(Error::Full)?;
            let mut children = Vec::new();
            for part in double.chunks(each) {
                let at = index.next().ok_or(Error::Full)?;
                table(disk, at, part)?;
                children.push(at as u32);
            }
            table(disk, top, &children)?;
            put32(&mut inode.data, 92, top as u32);
        }
        Ok(needed)
    }
    /// Junta los bloques seguidos en tramos `(lógico, físico, cuántos)`.
    fn runs(blocks: &[(u64, u64)]) -> Vec<(u64, u64, u64)> {
        let mut runs: Vec<(u64, u64, u64)> = Vec::new();
        for &(logical, physical) in blocks {
            match runs.last_mut() {
                Some((l, p, n)) if *l + *n == logical && *p + *n == physical && *n < 32768 => {
                    *n += 1;
                }
                _ => runs.push((logical, physical, 1)),
            }
        }
        runs
    }

    /// Escribe `data` en bloques nuevos y los anota en `inode`, que no tiene.
    fn fill(&self, disk: &mut dyn Disk, inode: &mut Inode, data: &[u8]) -> Result<()> {
        inode.data[40..100].fill(0);
        put32(&mut inode.data, 28, 0);
        inode.set_size(data.len() as u64);
        let mut flags = inode.flags() & !EXTENT_FLAG;
        if self.incompat & EXTENTS != 0 {
            flags |= EXTENT_FLAG;
        }
        put32(&mut inode.data, 32, flags);
        let blocks = self.allocate(disk, data.len().div_ceil(self.block))?;
        for (part, &block) in data.chunks(self.block).zip(&blocks) {
            let mut full = vec![0; self.block];
            full[..part.len()].copy_from_slice(part);
            self.write_block(disk, block, &full)?;
        }
        let listed: Vec<_> = (0..).zip(blocks.iter().copied()).collect();
        match self.set_blocks(disk, inode, &listed) {
            Ok(index) => {
                inode.add_sectors(((blocks.len() + index) * (self.block / 512)) as u32);
                Ok(())
            }
            Err(error) => {
                self.release(disk, &blocks)?;
                inode.data[40..100].fill(0);
                Err(error)
            }
        }
    }
    /// Libera los bloques de datos y de índice de un archivo.
    fn empty(&self, disk: &mut dyn Disk, inode: &Inode) -> Result<()> {
        let map = self.map(disk, inode, u64::MAX)?;
        let blocks: Vec<u64> = map
            .data
            .iter()
            .map(|&(_, p)| p)
            .chain(map.index.iter().copied())
            .filter(|&p| p != 0)
            .collect();
        self.release(disk, &blocks)
    }

    /// Un archivo que se puede modificar: normal y sin nada que perder.
    fn changeable(&self, inode: &Inode) -> Result<()> {
        if inode.directory() {
            return Err(Error::IsDirectory);
        }
        let locked = IMMUTABLE | APPEND_ONLY | ENCRYPTED | INLINE;
        // Los atributos en bloque aparte pueden estar compartidos.
        match !inode.regular() || inode.flags() & locked != 0 || u32_at(&inode.data, 104) != 0 {
            true => Err(Error::ReadOnly),
            false => Ok(()),
        }
    }

    fn put_directory(
        &self,
        disk: &mut dyn Disk,
        directory: &Inode,
        block: u64,
        data: &mut [u8],
    ) -> Result<()> {
        if self.checksums() {
            let tail = self.block - 12;
            // Los bloques del índice de un directorio grande no llevan esta cola.
            if u32_at(data, tail) != 0 || u16_at(data, tail + 4) != 12 || data[tail + 7] != 0xDE {
                return Err(Error::ReadOnly);
            }
            let crc = crc32c(self.inode_seed(directory), &data[..tail]);
            put32(data, tail + 8, crc);
        }
        self.write_block(disk, block, data)
    }

    fn record(&self, data: &mut [u8], at: usize, length: usize, inode: u32, name: &[u8]) {
        put32(data, at, inode);
        put16(data, at + 4, length as u16);
        data[at + 6] = name.len() as u8;
        data[at + 7] = u8::from(self.incompat & FILETYPE != 0);
        data[at + 8..at + 8 + name.len()].copy_from_slice(name);
    }

    /// Añade `name` al directorio; si no cabe, lo amplía con un bloque.
    fn insert(
        &self,
        disk: &mut dyn Disk,
        directory: &mut Inode,
        number: u32,
        name: &[u8],
        folder: bool,
    ) -> Result<()> {
        // Un directorio indexado ordena por resumen: no se sabe mantener.
        if directory.flags() & INDEXED != 0 {
            return Err(Error::ReadOnly);
        }
        let needed = (8 + name.len()).next_multiple_of(4);
        for block in self.directory_blocks(disk, directory)? {
            let mut data = self.read_block(disk, block)?;
            let spot = self
                .records(&data)?
                .into_iter()
                .find_map(|(at, inode, old)| {
                    let length = usize::from(u16_at(&data, at + 4));
                    let used = if inode == 0 {
                        0
                    } else {
                        (8 + old.len()).next_multiple_of(4)
                    };
                    // La cola de la suma parece una entrada libre: no se toca.
                    (data[at + 7] != 0xDE && length >= used + needed).then_some((at, used, length))
                });
            if let Some((at, used, length)) = spot {
                if used > 0 {
                    put16(&mut data, at + 4, used as u16);
                }
                self.record(&mut data, at + used, length - used, number, name);
                if folder && self.incompat & FILETYPE != 0 {
                    data[at + used + 7] = 2;
                }
                return self.put_directory(disk, directory, block, &mut data);
            }
        }
        let logical = directory.size() / self.block as u64;
        let map = self.map(disk, directory, u64::MAX)?;
        let block = self.allocate(disk, 1)?[0];
        let mut data = vec![0; self.block];
        let tail = if self.checksums() { 12 } else { 0 };
        self.record(&mut data, 0, self.block - tail, number, name);
        if folder && self.incompat & FILETYPE != 0 {
            data[7] = 2;
        }
        if tail != 0 {
            let at = self.block - 12;
            put16(&mut data, at + 4, 12);
            data[at + 7] = 0xDE;
        }
        self.put_directory(disk, directory, block, &mut data)?;
        let mut blocks = map.data;
        blocks.push((logical, block));
        let index = self.set_blocks(disk, directory, &blocks)?;
        self.release(disk, &map.index)?;
        directory.set_size((logical + 1) * self.block as u64);
        let added = 1 + index as i64 - map.index.len() as i64;
        let sectors = i64::from(u32_at(&directory.data, 28)) + added * (self.block / 512) as i64;
        put32(&mut directory.data, 28, sectors as u32);
        self.put_inode(disk, directory)
    }
    /// Quita `name` uniendo su hueco al de la entrada anterior.
    fn delete(&self, disk: &mut dyn Disk, directory: &Inode, name: &[u8]) -> Result<()> {
        for block in self.directory_blocks(disk, directory)? {
            let mut data = self.read_block(disk, block)?;
            let records: Vec<(usize, bool)> = self
                .records(&data)?
                .into_iter()
                .map(|(at, inode, n)| (at, inode != 0 && n == name))
                .collect();
            let Some(index) = records.iter().position(|r| r.1) else {
                continue;
            };
            let at = records[index].0;
            if index > 0 {
                let before = records[index - 1].0;
                let joined = u16_at(&data, before + 4) + u16_at(&data, at + 4);
                put16(&mut data, before + 4, joined);
            } else {
                put32(&mut data, at, 0);
            }
            return self.put_directory(disk, directory, block, &mut data);
        }
        Err(Error::NotFound)
    }

    /// Marca un inodo libre como usado y lo devuelve vacío.
    fn new_inode(&self, disk: &mut dyn Disk) -> Result<Inode> {
        for group in 0..self.groups() {
            let mut descriptor = self.group(disk, group)?;
            if u16_at(&descriptor, 18) & INODE_UNINIT != 0 {
                continue;
            }
            let at = self.wide_block(&descriptor, 4, 36);
            let mut bitmap = self.read_block(disk, at)?;
            let first = group * self.inodes_per_group + 1;
            let free = (0..self.inodes_per_group as usize).find(|&bit| {
                bitmap[bit / 8] & 1 << (bit % 8) == 0 && first + bit as u32 >= self.first_inode
            });
            let Some(bit) = free else {
                continue;
            };
            bitmap[bit / 8] |= 1 << (bit % 8);
            self.put_bitmap(disk, &mut descriptor, &bitmap, true)?;
            self.count(&mut descriptor, 14, 46, -1);
            if self.checksums() {
                // El final de la tabla que nunca se ha usado encoge.
                let mut unused = u32::from(u16_at(&descriptor, 28));
                if self.descriptor >= 64 {
                    unused |= u32::from(u16_at(&descriptor, 50)) << 16;
                }
                let after = self.inodes_per_group - bit as u32 - 1;
                if after < unused {
                    self.count(
                        &mut descriptor,
                        28,
                        50,
                        i64::from(after) - i64::from(unused),
                    );
                }
            }
            self.put_group(disk, group, &mut descriptor)?;
            self.totals(disk, 0, -1)?;
            let mut inode = Inode {
                number: first + bit as u32,
                data: vec![0; self.inode_size],
            };
            if self.inode_size > 128 {
                put16(&mut inode.data, 128, 32);
            }
            return Ok(inode);
        }
        Err(Error::Full)
    }

    fn free_inode(&self, disk: &mut dyn Disk, number: u32) -> Result<()> {
        let group = (number - 1) / self.inodes_per_group;
        let bit = ((number - 1) % self.inodes_per_group) as usize;
        let mut descriptor = self.group(disk, group)?;
        let at = self.wide_block(&descriptor, 4, 36);
        let mut bitmap = self.read_block(disk, at)?;
        bitmap[bit / 8] &= !(1 << (bit % 8));
        self.put_bitmap(disk, &mut descriptor, &bitmap, true)?;
        self.count(&mut descriptor, 14, 46, 1);
        self.put_group(disk, group, &mut descriptor)?;
        self.totals(disk, 0, 1)
    }

    /// Crea o sustituye un archivo. Al sustituirlo conserva el inodo, con su
    /// dueño y permisos, y libera lo antiguo al final.
    pub fn write(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<()> {
        self.writable()?;
        let (mut directory, name) = self.parent(disk, path)?;
        if let Some(number) = self.find(disk, &directory, name)? {
            let old = self.inode(disk, number)?;
            self.changeable(&old)?;
            let mut inode = Inode {
                number,
                data: old.data.clone(),
            };
            self.fill(disk, &mut inode, data)?;
            self.put_inode(disk, &mut inode)?;
            return self.empty(disk, &old);
        }
        if directory.flags() & INDEXED != 0 {
            return Err(Error::ReadOnly);
        }
        let mut inode = self.new_inode(disk)?;
        put16(&mut inode.data, 0, REGULAR | 0o644);
        put16(&mut inode.data, 26, 1);
        // La fecha del último montaje: no hay reloj que consultar aquí.
        let when = u32_at(&superblock(disk, self.start)?, 44);
        for at in [8, 12, 16] {
            put32(&mut inode.data, at, when);
        }
        let done = self
            .fill(disk, &mut inode, data)
            .and_then(|()| self.put_inode(disk, &mut inode))
            .and_then(|()| self.insert(disk, &mut directory, inode.number, name, false));
        if done.is_err() {
            // Se deshace para no dejar un inodo sin nombre.
            self.drop_inode(disk, inode)?;
        }
        done
    }

    /// Añade `data` al final sin reescribir lo que ya había; si no existe, lo
    /// crea.
    pub fn append(&self, disk: &mut dyn Disk, path: &[u8], data: &[u8]) -> Result<()> {
        self.writable()?;
        let (directory, name) = self.parent(disk, path)?;
        let Some(number) = self.find(disk, &directory, name)? else {
            return self.write(disk, path, data);
        };
        let mut inode = self.inode(disk, number)?;
        self.changeable(&inode)?;
        let length = inode.size();
        let blocks = length.div_ceil(self.block as u64);
        let map = self.map(disk, &inode, blocks)?;
        let whole = map.data.len() as u64 == blocks
            && (0..).zip(&map.data).all(|(i, &(l, p))| l == i && p != 0);
        // Con huecos se rehace entero: añadir los perdería de vista.
        if !whole {
            let (mut all, _) = self.read_from(disk, path, 0, usize::MAX)?;
            all.try_reserve(data.len()).map_err(|_| Error::Full)?;
            all.extend_from_slice(data);
            return self.write(disk, path, &all);
        }
        let used = (length % self.block as u64) as usize;
        let room = match used {
            0 => 0,
            used => data.len().min(self.block - used),
        };
        let (head, tail) = data.split_at(room);
        if !head.is_empty() {
            let &(_, last) = map.data.last().ok_or(Error::Corrupt)?;
            let mut full = self.read_block(disk, last)?;
            full[used..used + head.len()].copy_from_slice(head);
            self.write_block(disk, last, &full)?;
        }
        if !tail.is_empty() {
            let added = self.allocate(disk, tail.len().div_ceil(self.block))?;
            for (part, &block) in tail.chunks(self.block).zip(&added) {
                let mut full = vec![0; self.block];
                full[..part.len()].copy_from_slice(part);
                self.write_block(disk, block, &full)?;
            }
            let mut listed = map.data;
            listed.extend((blocks..).zip(added.iter().copied()));
            let index = match self.set_blocks(disk, &mut inode, &listed) {
                Ok(index) => index,
                Err(error) => {
                    self.release(disk, &added)?;
                    return Err(error);
                }
            };
            let sectors = (listed.len() + index) * (self.block / 512);
            put32(&mut inode.data, 28, sectors as u32);
        }
        inode.set_size(length + data.len() as u64);
        self.put_inode(disk, &mut inode)?;
        match tail.is_empty() {
            true => Ok(()),
            false => self.release(disk, &map.index),
        }
    }
    /// Libera un inodo sin nombres y sus bloques.
    fn drop_inode(&self, disk: &mut dyn Disk, mut inode: Inode) -> Result<()> {
        if inode.flags() & EXTENT_FLAG != 0 && u16_at(&inode.data, 40) == 0xF30A
            || inode.data[40..100].iter().any(|&b| b != 0)
        {
            self.empty(disk, &inode)?;
        }
        inode.data[40..100].fill(0);
        if inode.flags() & EXTENT_FLAG != 0 {
            Self::set_root(&mut inode, 0, &[]);
        }
        inode.set_size(0);
        put32(&mut inode.data, 28, 0);
        put16(&mut inode.data, 26, 0);
        // Una fecha de borrado grande: las pequeñas son la lista de huérfanos.
        let when = u32_at(&superblock(disk, self.start)?, 48).max(self.inodes + 1);
        put32(&mut inode.data, 20, when);
        self.put_inode(disk, &mut inode)?;
        self.free_inode(disk, inode.number)
    }

    /// Cuenta una carpeta más o menos en el grupo de su inodo.
    fn folders(&self, disk: &mut dyn Disk, number: u32, change: i64) -> Result<()> {
        let group = (number - 1) / self.inodes_per_group;
        let mut descriptor = self.group(disk, group)?;
        self.count(&mut descriptor, 16, 48, change);
        self.put_group(disk, group, &mut descriptor)
    }

    /// El primer bloque de una carpeta vacía: `.` y `..`.
    fn first_block(&self, own: u32, parent: u32) -> Vec<u8> {
        let mut data = vec![0; self.block];
        let tail = if self.checksums() { 12 } else { 0 };
        self.record(&mut data, 0, 12, own, b".");
        self.record(&mut data, 12, self.block - 12 - tail, parent, b"..");
        for at in [0, 12] {
            if self.incompat & FILETYPE != 0 {
                data[at + 7] = 2;
            }
        }
        if tail != 0 {
            let at = self.block - 12;
            put16(&mut data, at + 4, 12);
            data[at + 7] = 0xDE;
        }
        data
    }

    /// Da a `inode` un bloque con `.` y `..` y lo guarda como carpeta.
    fn make_directory(&self, disk: &mut dyn Disk, inode: &mut Inode, parent: u32) -> Result<()> {
        put16(&mut inode.data, 0, DIRECTORY | 0o755);
        put16(&mut inode.data, 26, 2);
        let when = u32_at(&superblock(disk, self.start)?, 44);
        for at in [8, 12, 16] {
            put32(&mut inode.data, at, when);
        }
        if self.incompat & EXTENTS != 0 {
            let flags = inode.flags() | EXTENT_FLAG;
            put32(&mut inode.data, 32, flags);
        }
        let block = self.allocate(disk, 1)?[0];
        self.set_blocks(disk, inode, &[(0, block)])?;
        inode.set_size(self.block as u64);
        put32(&mut inode.data, 28, (self.block / 512) as u32);
        let mut data = self.first_block(inode.number, parent);
        self.put_directory(disk, inode, block, &mut data)?;
        self.put_inode(disk, inode)
    }

    pub fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        self.writable()?;
        let (mut directory, name) = self.parent(disk, path)?;
        if self.find(disk, &directory, name)?.is_some() {
            return Err(Error::Exists);
        }
        if directory.flags() & INDEXED != 0 {
            return Err(Error::ReadOnly);
        }
        let mut inode = self.new_inode(disk)?;
        let done = self
            .make_directory(disk, &mut inode, directory.number)
            .and_then(|()| self.insert(disk, &mut directory, inode.number, name, true));
        if let Err(error) = done {
            self.drop_inode(disk, inode)?;
            return Err(error);
        }
        let links = u16_at(&directory.data, 26);
        put16(&mut directory.data, 26, links + 1);
        self.put_inode(disk, &mut directory)?;
        self.folders(disk, inode.number, 1)
    }

    pub fn rmdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        self.writable()?;
        let (mut directory, name) = self.parent(disk, path)?;
        let number = self.find(disk, &directory, name)?.ok_or(Error::NotFound)?;
        let inode = self.inode(disk, number)?;
        if !inode.directory() {
            return Err(Error::NotFound);
        }
        if inode.flags() & (IMMUTABLE | APPEND_ONLY) != 0 || u32_at(&inode.data, 104) != 0 {
            return Err(Error::ReadOnly);
        }
        for block in self.directory_blocks(disk, &inode)? {
            let data = self.read_block(disk, block)?;
            let used = self.records(&data)?.into_iter();
            if used
                .into_iter()
                .any(|(_, n, name)| n != 0 && name != b"." && name != b"..")
            {
                return Err(Error::NotEmpty);
            }
        }
        self.delete(disk, &directory, name)?;
        self.folders(disk, number, -1)?;
        self.drop_inode(disk, inode)?;
        // `delete` no cambia el inodo de la carpeta que la contiene.
        let links = u16_at(&directory.data, 26);
        put16(&mut directory.data, 26, links.saturating_sub(1));
        self.put_inode(disk, &mut directory)
    }
    pub fn remove(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        self.writable()?;
        let (directory, name) = self.parent(disk, path)?;
        let number = self.find(disk, &directory, name)?.ok_or(Error::NotFound)?;
        let mut inode = self.inode(disk, number)?;
        self.changeable(&inode)?;
        self.delete(disk, &directory, name)?;
        let links = u16_at(&inode.data, 26);
        if links > 1 {
            put16(&mut inode.data, 26, links - 1);
            return self.put_inode(disk, &mut inode);
        }
        self.drop_inode(disk, inode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::DiskError;

    #[test]
    fn formats_and_keeps_folders() {
        // Un solo grupo y varios, con sobra al final.
        for megabytes in [34, 300] {
            let mut disk = Image(vec![0xAA; (megabytes << 20) + 2048 * 512]);
            let sectors = (megabytes as u64) << 11;
            create(&mut disk, 2048, sectors).unwrap();
            let v = open(&mut disk, 2048).unwrap();
            assert_eq!(v.kind(), "ext4");
            v.mkdir(&mut disk, b"N").unwrap();
            v.mkdir(&mut disk, b"N/etc").unwrap();
            assert_eq!(v.mkdir(&mut disk, b"N/etc"), Err(Error::Exists));
            v.write(&mut disk, b"N/etc/note", b"kept").unwrap();
            assert_eq!(v.rmdir(&mut disk, b"N/etc"), Err(Error::NotEmpty));
            assert_eq!(v.read(&mut disk, b"N/etc/note", 10).unwrap().0, b"kept");
            v.mkdir(&mut disk, b"gone").unwrap();
            v.rmdir(&mut disk, b"gone").unwrap();
            assert_eq!(v.list(&mut disk, b"").unwrap().len(), 2);
            if let Ok(path) = std::env::var("NANO_EXT_MADE") {
                let name = alloc::format!("{path}.{megabytes}");
                std::fs::write(name, &disk.0[2048 * 512..]).unwrap();
            }
        }
    }

    #[test]
    fn checksum_matches_the_standard() {
        assert_eq!(!crc32c(!0, b"123456789"), 0xE306_9283);
    }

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

    /// Con `NANO_EXT_IMAGE` apuntando a una imagen de `mkfs` que contenga
    /// `seed.txt`, la modifica para que `e2fsck` la revise después.
    #[test]
    fn changes_a_real_image() {
        let Ok(path) = std::env::var("NANO_EXT_IMAGE") else {
            return;
        };
        let mut disk = Image(std::fs::read(&path).unwrap());
        let v = open(&mut disk, 0).expect("volume");
        let (seed, _) = v.read(&mut disk, b"seed.txt", 100).unwrap();
        assert_eq!(seed, b"seed\n");
        let big: Vec<u8> = (0..60_000).map(|i| i as u8).collect();
        v.write(&mut disk, b"big.bin", &big).unwrap();
        // Trozos desde cualquier posición, también más allá del final.
        for at in [0, 1, 511, 512, 4097, 33_000, 59_999, 60_000, 70_000] {
            let from = at.min(big.len());
            let want = &big[from..(from + 5000).min(big.len())];
            let (got, _) = v.read_from(&mut disk, b"big.bin", at as u64, 5000).unwrap();
            assert_eq!(got, want, "desde {at}");
        }
        v.write(&mut disk, b"new.txt", b"first\n").unwrap();
        v.write(&mut disk, b"new.txt", b"written by nano\n")
            .unwrap();
        v.write(&mut disk, b"seed.txt", b"").unwrap();
        v.write(&mut disk, b"folder/inside.txt", b"inside\n")
            .unwrap();
        // Suficientes nombres largos para que el directorio crezca.
        for i in 0..80 {
            let name = alloc::format!("folder/a-rather-long-file-name-number-{i:03}");
            v.write(&mut disk, name.as_bytes(), b"x").unwrap();
        }
        for i in (0..80).step_by(2) {
            let name = alloc::format!("folder/a-rather-long-file-name-number-{i:03}");
            v.remove(&mut disk, name.as_bytes()).unwrap();
        }
        v.write(&mut disk, b"gone.bin", &big).unwrap();
        v.remove(&mut disk, b"gone.bin").unwrap();
        assert_eq!(v.read(&mut disk, b"big.bin", 70_000).unwrap().0, big);
        assert_eq!(v.list(&mut disk, b"folder").unwrap().len(), 41);
        std::fs::write(&path, disk.0).unwrap();
    }
}
