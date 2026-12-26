//! Instalación en un disco vacío: GPT con una partición EFI. Nunca escribe en
//! un disco que tenga datos en sus extremos.

use alloc::vec;
use alloc::vec::Vec;

pub const SECTOR: usize = 512;
/// Primer sector de la partición (1 MiB).
pub const PARTITION_START: u64 = 2048;
/// Zona de cada extremo que debe estar a cero.
const GUARD: u64 = 2048;
const ENTRIES: u64 = 32; // sectores: 128 entradas de 128 bytes
/// Tipo «partición EFI», en el orden de bytes de GPT.
const ESP_TYPE: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
// Identificadores fijos: la instalación es reproducible.
const DISK_GUID: [u8; 16] = *b"NanoOS-disk-0001";
const PARTITION_GUID: [u8; 16] = *b"NanoOS-part-0001";

#[derive(Debug, PartialEq, Eq)]
pub struct DiskError;

/// Disco por sectores de 512 bytes; los búferes miden un múltiplo.
pub trait Disk {
    fn sectors(&self) -> u64;
    fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError>;
    fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum InstallError {
    TooSmall,
    NotEmpty,
    Disk,
    /// Lo leído no coincide con lo escrito.
    Verify,
    /// El disco no tiene una instalación nuestra.
    NotInstalled,
}

impl From<DiskError> for InstallError {
    fn from(_: DiskError) -> Self {
        InstallError::Disk
    }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & 0_u32.wrapping_sub(c & 1))
        })
    })
}

fn put(buffer: &mut [u8], offset: usize, bytes: &[u8]) {
    buffer[offset..offset + bytes.len()].copy_from_slice(bytes);
}

fn header(total: u64, current: u64, entries_at: u64, entries_crc: u32) -> [u8; SECTOR] {
    let mut h = [0; SECTOR];
    let backup = if current == 1 { total - 1 } else { 1 };
    put(&mut h, 0, b"EFI PART");
    put(&mut h, 8, &0x0001_0000_u32.to_le_bytes());
    put(&mut h, 12, &92_u32.to_le_bytes());
    put(&mut h, 24, &current.to_le_bytes());
    put(&mut h, 32, &backup.to_le_bytes());
    put(&mut h, 40, &(2 + ENTRIES).to_le_bytes());
    put(&mut h, 48, &(total - 2 - ENTRIES).to_le_bytes());
    put(&mut h, 56, &DISK_GUID);
    put(&mut h, 72, &entries_at.to_le_bytes());
    put(&mut h, 80, &128_u32.to_le_bytes());
    put(&mut h, 84, &128_u32.to_le_bytes());
    put(&mut h, 88, &entries_crc.to_le_bytes());
    let crc = crc32(&h[..92]);
    put(&mut h, 16, &crc.to_le_bytes());
    h
}

fn entries(sectors: u64) -> Vec<u8> {
    let mut table = vec![0; ENTRIES as usize * SECTOR];
    put(&mut table, 0, &ESP_TYPE);
    put(&mut table, 16, &PARTITION_GUID);
    put(&mut table, 32, &PARTITION_START.to_le_bytes());
    put(
        &mut table,
        40,
        &(PARTITION_START + sectors - 1).to_le_bytes(),
    );
    for (i, byte) in b"NANO".iter().enumerate() {
        table[56 + 2 * i] = *byte;
    }
    table
}

/// MBR de protección: una partición de tipo GPT que cubre el disco.
fn protective_mbr(total: u64) -> [u8; SECTOR] {
    let mut mbr = [0; SECTOR];
    put(&mut mbr, 446 + 1, &[0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF]);
    put(&mut mbr, 446 + 8, &1_u32.to_le_bytes());
    let size = u32::try_from(total - 1).unwrap_or(u32::MAX);
    put(&mut mbr, 446 + 12, &size.to_le_bytes());
    put(&mut mbr, 510, &[0x55, 0xAA]);
    mbr
}

fn is_blank(disk: &mut dyn Disk, first: u64, count: u64) -> Result<bool, DiskError> {
    let mut chunk = [0; 8 * SECTOR];
    for sector in (first..first + count).step_by(8) {
        disk.read(sector, &mut chunk)?;
        if chunk.iter().any(|&b| b != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn write_checked(disk: &mut dyn Disk, sector: u64, data: &[u8]) -> Result<(), InstallError> {
    disk.write(sector, data)?;
    let mut back = [0; 8 * SECTOR];
    for (index, chunk) in data.chunks(back.len()).enumerate() {
        let read = &mut back[..chunk.len()];
        disk.read(sector + 8 * index as u64, read)?;
        if read != chunk {
            return Err(InstallError::Verify);
        }
    }
    Ok(())
}

/// ¿Se puede instalar en `disk` un volumen de `bytes`? No escribe nada.
pub fn check(disk: &mut dyn Disk, bytes: usize) -> Result<(), InstallError> {
    let total = disk.sectors();
    let sectors = bytes.div_ceil(SECTOR) as u64;
    if total < PARTITION_START + sectors + GUARD {
        return Err(InstallError::TooSmall);
    }
    if !is_blank(disk, 0, GUARD)? || !is_blank(disk, total - GUARD, GUARD)? {
        return Err(InstallError::NotEmpty);
    }
    Ok(())
}

/// Crea la tabla de particiones y copia `volume` (FAT) en la partición EFI.
pub fn install(disk: &mut dyn Disk, volume: &[u8]) -> Result<(), InstallError> {
    check(disk, volume.len())?;
    let total = disk.sectors();
    let sectors = volume.len().div_ceil(SECTOR) as u64;
    // La partición deja sitio para que una actualización pueda crecer.
    let room = (2 * sectors).min(total - PARTITION_START - GUARD);

    // Las tablas van al final: un corte antes deja el disco «vacío».
    write_checked(disk, PARTITION_START, volume)?;
    let table = entries(room);
    let crc = crc32(&table);
    let backup_entries = total - 1 - ENTRIES;
    write_checked(disk, backup_entries, &table)?;
    write_checked(
        disk,
        total - 1,
        &header(total, total - 1, backup_entries, crc),
    )?;
    write_checked(disk, 2, &table)?;
    write_checked(disk, 1, &header(total, 1, 2, crc))?;
    write_checked(disk, 0, &protective_mbr(total))
}

/// Sectores de la partición, si el disco lo instaló [`install`].
pub fn installed(disk: &mut dyn Disk) -> Result<u64, InstallError> {
    if disk.sectors() < PARTITION_START {
        return Err(InstallError::NotInstalled);
    }
    let mut header = [0; SECTOR];
    disk.read(1, &mut header)?;
    let mut entry = [0; SECTOR];
    disk.read(2, &mut entry)?;
    let field = |at: usize| u64::from_le_bytes(*entry[at..].first_chunk().unwrap_or(&[0; 8]));
    let (first, last) = (field(32), field(40));
    let ours = header.starts_with(b"EFI PART")
        && header[56..72] == DISK_GUID
        && entry[16..32] == PARTITION_GUID
        && first == PARTITION_START
        && last >= first
        && last < disk.sectors();
    ours.then(|| last - first + 1)
        .ok_or(InstallError::NotInstalled)
}

/// Sustituye el volumen de un disco instalado. No es atómico: un corte a
/// medias puede dejarlo sin arrancar.
pub fn rewrite(disk: &mut dyn Disk, volume: &[u8]) -> Result<(), InstallError> {
    if volume.len().div_ceil(SECTOR) as u64 > installed(disk)? {
        return Err(InstallError::TooSmall);
    }
    write_checked(disk, PARTITION_START, volume)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory {
        data: Vec<u8>,
        /// Sector que no retiene lo escrito.
        broken: Option<u64>,
    }

    impl Memory {
        fn new(sectors: usize) -> Self {
            Self {
                data: vec![0; sectors * SECTOR],
                broken: None,
            }
        }
    }

    impl Disk for Memory {
        fn sectors(&self) -> u64 {
            (self.data.len() / SECTOR) as u64
        }
        fn read(&mut self, sector: u64, data: &mut [u8]) -> Result<(), DiskError> {
            let start = sector as usize * SECTOR;
            let source = self.data.get(start..start + data.len()).ok_or(DiskError)?;
            data.copy_from_slice(source);
            Ok(())
        }
        fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), DiskError> {
            let start = sector as usize * SECTOR;
            let target = self
                .data
                .get_mut(start..start + data.len())
                .ok_or(DiskError)?;
            target.copy_from_slice(data);
            if self.broken == Some(sector) {
                target[0] ^= 1;
            }
            Ok(())
        }
    }

    const VOLUME: [u8; 4 * SECTOR] = [7; 4 * SECTOR];

    #[test]
    fn writes_a_consistent_gpt() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let mut disk = Memory::new(8192);
        install(&mut disk, &VOLUME).unwrap();
        let sector = |n: usize| &disk.data[n * SECTOR..(n + 1) * SECTOR];
        assert_eq!(sector(0)[450], 0xEE);
        for (lba, entries_at) in [(1, 2), (8191, 8159)] {
            let mut h = sector(lba)[..92].to_vec();
            let stored = u32::from_le_bytes(*h[16..].first_chunk().unwrap());
            h[16..20].fill(0);
            assert_eq!(&h[..8], b"EFI PART");
            assert_eq!(crc32(&h), stored);
            let table = &disk.data[entries_at * SECTOR..][..32 * SECTOR];
            assert_eq!(crc32(table).to_le_bytes(), h[88..92]);
        }
        assert_eq!(&disk.data[2048 * SECTOR..][..VOLUME.len()], VOLUME);
    }

    #[test]
    fn rewrites_only_its_own_installations() {
        let mut disk = Memory::new(8192);
        assert_eq!(installed(&mut disk), Err(InstallError::NotInstalled));
        assert_eq!(rewrite(&mut disk, &VOLUME), Err(InstallError::NotInstalled));
        install(&mut disk, &VOLUME).unwrap();
        // El doble de lo que ocupa el volumen.
        assert_eq!(installed(&mut disk), Ok(8));
        rewrite(&mut disk, &[9; SECTOR]).unwrap();
        assert_eq!(disk.data[2048 * SECTOR], 9);
        assert_eq!(
            rewrite(&mut disk, &[1; 9 * SECTOR]),
            Err(InstallError::TooSmall)
        );
    }

    #[test]
    fn refuses_used_or_small_disks_and_detects_bad_writes() {
        for used in [0, 2047, 8191] {
            let mut disk = Memory::new(8192);
            disk.data[used * SECTOR + 9] = 1;
            let before = disk.data.clone();
            assert_eq!(install(&mut disk, &VOLUME), Err(InstallError::NotEmpty));
            assert_eq!(disk.data, before, "no debe escribir nada");
        }
        let mut small = Memory::new(4096);
        assert_eq!(install(&mut small, &VOLUME), Err(InstallError::TooSmall));
        let mut bad = Memory::new(8192);
        bad.broken = Some(PARTITION_START);
        assert_eq!(install(&mut bad, &VOLUME), Err(InstallError::Verify));
        assert_eq!(bad.data[0], 0, "sin tabla si la copia falla");
    }
}
