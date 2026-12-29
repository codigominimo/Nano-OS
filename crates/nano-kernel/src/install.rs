//! Instalación en un disco vacío: GPT con una partición EFI o, con cargador,
//! tres: el cargador y dos sistemas. Nunca escribe en un disco que tenga datos
//! en sus extremos.

use crate::boot_state::{self, State};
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
/// Tipo propio de las particiones de sistema: el firmware no las arranca solo.
const SYSTEM_TYPE: [u8; 16] = *b"NanoOS-system-01";
/// «Datos básicos», para que otros sistemas también la monten.
const DATA_TYPE: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
/// «Sistema de archivos de Linux», para ext4.
const LINUX_TYPE: [u8; 16] = [
    0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4,
];
const DATA_GUID: [u8; 16] = *b"NanoOS-data-0001";
/// Con menos no hay partición de datos: FAT32 pide unos 34 MiB.
const DATA_MIN: u64 = 34 * 2048;
/// Con datos detrás, que ya no le dejan crecer, a cada sistema le toca al
/// menos esta fracción del disco.
const SYSTEM_SHARE: u64 = 64;
/// La partición del cargador mide 1 MiB.
const LOADER_SECTORS: u64 = 2048;
/// Primer sector del sistema A.
const SYSTEM_START: u64 = PARTITION_START + LOADER_SECTORS;
const SYSTEM_A: [u8; 16] = *b"NanoOS-system-0A";
const SYSTEM_B: [u8; 16] = *b"NanoOS-system-0B";
// Identificadores fijos: la instalación es reproducible.
const DISK_GUID: [u8; 16] = *b"NanoOS-disk-0001";
const PARTITION_GUID: [u8; 16] = *b"NanoOS-part-0001";

#[derive(Debug, PartialEq, Eq)]
pub struct DiskError;

/// Con qué se formatea la partición de datos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// Lo leen y escriben Windows, macOS y Linux, sin el límite de 4 GiB.
    #[default]
    Exfat,
    Fat32,
    /// Hasta 16 TiB.
    Ext4,
    Ntfs,
}

/// A partir de este tamaño de disco hay partición de datos seguro, y se
/// pregunta el formato.
pub const ASK_FORMAT: u64 = 100 * 2048;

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

type Partition = ([u8; 16], [u8; 16], u64, u64);

/// Tabla con una entrada por partición: tipo, identificador, inicio y tamaño.
fn entries(partitions: &[Partition]) -> Vec<u8> {
    let mut table = vec![0; ENTRIES as usize * SECTOR];
    for (entry, (kind, id, start, sectors)) in table.chunks_mut(128).zip(partitions) {
        put(entry, 0, kind);
        put(entry, 16, id);
        put(entry, 32, &start.to_le_bytes());
        put(entry, 40, &(start + sectors - 1).to_le_bytes());
        for (i, byte) in b"NANO".iter().enumerate() {
            entry[56 + 2 * i] = *byte;
        }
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

/// El hueco de cada uno de `count` sistemas de `sectors` a partir de `first`, y
/// si detrás cabe una partición de datos.
fn room(total: u64, first: u64, count: u64, sectors: u64) -> (u64, bool) {
    let wide = (2 * sectors).max(total / SYSTEM_SHARE);
    if first + count * wide + DATA_MIN + GUARD <= total {
        (wide, true)
    } else {
        ((2 * sectors).min((total - first - GUARD) / count), false)
    }
}

/// Formatea como FAT32 lo que queda desde `after`.
fn data_partition(
    disk: &mut dyn Disk,
    after: u64,
    format: Format,
) -> Result<Partition, InstallError> {
    let start = after.next_multiple_of(2048);
    let mut sectors = disk.sectors() - GUARD - start;
    match format {
        Format::Exfat => {
            crate::exfat::create(disk, start, sectors).map_err(|_| InstallError::Disk)?;
        }
        Format::Fat32 => {
            sectors = sectors.min(u64::from(u32::MAX));
            crate::fat32::create(disk, start, sectors as u32)?;
        }
        Format::Ext4 => {
            crate::ext4::create(disk, start, sectors).map_err(|_| InstallError::Disk)?;
        }
        Format::Ntfs => {
            crate::ntfs::create(disk, start, sectors).map_err(|_| InstallError::Disk)?;
        }
    }
    let kind = match format {
        Format::Ext4 => LINUX_TYPE,
        _ => DATA_TYPE,
    };
    Ok((kind, DATA_GUID, start, sectors))
}

/// Borra las tablas y el principio de cada extremo: el disco queda «vacío».
/// Todo lo que tuviera se pierde.
pub fn wipe(disk: &mut dyn Disk) -> Result<(), InstallError> {
    let total = disk.sectors();
    if total < 2 * GUARD {
        return Err(InstallError::TooSmall);
    }
    let zeros = [0; 8 * SECTOR];
    for first in [0, total - GUARD] {
        for at in (0..GUARD).step_by(8) {
            disk.write(first + at, &zeros)?;
        }
    }
    Ok(())
}

/// Crea la tabla de particiones y copia `volume` (FAT) en la partición EFI. El
/// resto del disco, si basta, queda para datos.
pub fn install(disk: &mut dyn Disk, volume: &[u8], format: Format) -> Result<(), InstallError> {
    check(disk, volume.len())?;
    let total = disk.sectors();
    let sectors = volume.len().div_ceil(SECTOR) as u64;
    // La partición deja sitio para que una actualización pueda crecer.
    let (room, data) = room(total, PARTITION_START, 1, sectors);

    // Las tablas van al final: un corte antes deja el disco «vacío».
    write_checked(disk, PARTITION_START, volume)?;
    let mut partitions = vec![(ESP_TYPE, PARTITION_GUID, PARTITION_START, room)];
    if data {
        partitions.push(data_partition(disk, PARTITION_START + room, format)?);
    }
    write_tables(disk, &partitions)
}

fn write_tables(disk: &mut dyn Disk, partitions: &[Partition]) -> Result<(), InstallError> {
    let total = disk.sectors();
    let table = entries(partitions);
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

/// Instala el cargador y `system` en el primero de dos huecos de sistema.
pub fn install_slots(
    disk: &mut dyn Disk,
    loader: &[u8],
    system: &[u8],
    format: Format,
) -> Result<(), InstallError> {
    let total = disk.sectors();
    let sectors = system.len().div_ceil(SECTOR) as u64;
    if loader.len() as u64 > boot_state::SECTOR_IN_ESP * SECTOR as u64 {
        return Err(InstallError::TooSmall);
    }
    check(disk, (LOADER_SECTORS + 2 * sectors) as usize * SECTOR)?;
    let (room, data) = room(total, SYSTEM_START, 2, sectors);
    // El segundo hueco queda sin sistema: que no arranque restos anteriores.
    write_checked(disk, SYSTEM_START + room, &[0; SECTOR])?;
    write_checked(disk, SYSTEM_START, system)?;
    write_checked(disk, PARTITION_START, loader)?;
    let first = State {
        active: 0,
        candidate: None,
        tried: false,
    };
    write_state(disk, &first)?;
    let mut partitions = vec![
        (ESP_TYPE, PARTITION_GUID, PARTITION_START, LOADER_SECTORS),
        (SYSTEM_TYPE, SYSTEM_A, SYSTEM_START, room),
        (SYSTEM_TYPE, SYSTEM_B, SYSTEM_START + room, room),
    ];
    if data {
        partitions.push(data_partition(disk, SYSTEM_START + 2 * room, format)?);
    }
    write_tables(disk, &partitions)
}

/// Sector de `STATE` en el disco.
const STATE_SECTOR: u64 = PARTITION_START + boot_state::SECTOR_IN_ESP;

fn write_state(disk: &mut dyn Disk, state: &State) -> Result<(), InstallError> {
    write_checked(disk, STATE_SECTOR, &state.encode())
}

/// Un disco instalado por [`install`] o [`install_slots`].
struct Layout {
    /// Inicio de cada sistema; el segundo solo con cargador.
    systems: [Option<u64>; 2],
    /// Sectores de cada uno.
    sectors: u64,
    /// Falta en los discos sin cargador, o con uno que no lo lee.
    state: Option<State>,
}

fn layout(disk: &mut dyn Disk) -> Result<Layout, InstallError> {
    if disk.sectors() < PARTITION_START {
        return Err(InstallError::NotInstalled);
    }
    let mut header = [0; SECTOR];
    disk.read(1, &mut header)?;
    // Las tres primeras entradas caben en un sector.
    let mut table = [0; SECTOR];
    disk.read(2, &mut table)?;
    let ours = header.starts_with(b"EFI PART")
        && header[56..72] == DISK_GUID
        && table[16..32] == PARTITION_GUID;
    let total = disk.sectors();
    let partition = |index: usize| {
        let entry = &table[128 * index..];
        let field = |at: usize| u64::from_le_bytes(*entry[at..].first_chunk().unwrap_or(&[0; 8]));
        let (first, last) = (field(32), field(40));
        (first >= PARTITION_START && last >= first && last < total)
            .then(|| (first, last - first + 1))
    };
    // Los discos con una sola partición son el sistema.
    let two = table[128 + 16..128 + 32] == SYSTEM_A;
    let (first, sectors) = partition(usize::from(two))
        .filter(|_| ours)
        .ok_or(InstallError::NotInstalled)?;
    if !two {
        return Ok(Layout {
            systems: [Some(first), None],
            sectors,
            state: None,
        });
    }
    let second = partition(2).filter(|p| p.1 == sectors).map(|p| p.0);
    let mut sector = [0; SECTOR];
    disk.read(STATE_SECTOR, &mut sector)?;
    Ok(Layout {
        systems: [Some(first), second],
        sectors,
        state: State::decode(&sector),
    })
}

impl Layout {
    fn system(&self, index: u8) -> Result<u64, InstallError> {
        self.systems
            .get(usize::from(index))
            .copied()
            .flatten()
            .ok_or(InstallError::NotInstalled)
    }

    fn active(&self) -> u8 {
        self.state.map_or(0, |s| s.active)
    }
}

/// Inicio y sectores que ocupa el volumen del sistema fijo, que pueden ser
/// muchos menos que los de su partición.
pub fn installed(disk: &mut dyn Disk) -> Result<(u64, u64), InstallError> {
    let layout = layout(disk)?;
    let first = layout.system(layout.active())?;
    let mut boot = [0; SECTOR];
    disk.read(first, &mut boot)?;
    let sectors = match u16::from_le_bytes([boot[19], boot[20]]) {
        0 => u32::from_le_bytes([boot[32], boot[33], boot[34], boot[35]]).into(),
        short => u64::from(short),
    };
    let used = if sectors == 0 {
        layout.sectors
    } else {
        sectors.min(layout.sectors)
    };
    Ok((first, used))
}

fn fits(volume: &[u8], sectors: u64) -> Result<(), InstallError> {
    if volume.len().div_ceil(SECTOR) as u64 > sectors {
        return Err(InstallError::TooSmall);
    }
    Ok(())
}

/// Sustituye el volumen del sistema fijo. No es atómico: un corte a medias
/// puede dejarlo sin arrancar.
pub fn rewrite(disk: &mut dyn Disk, volume: &[u8]) -> Result<(), InstallError> {
    let layout = layout(disk)?;
    fits(volume, layout.sectors)?;
    // Un candidato anterior desharía el cambio.
    if let Some(state) = layout.state.filter(|s| s.candidate.is_some()) {
        let kept = State {
            candidate: None,
            tried: false,
            ..state
        };
        write_state(disk, &kept)?;
    }
    write_checked(disk, layout.system(layout.active())?, volume)
}

/// ¿Admite el disco probar un sistema nuevo y volver atrás?
pub fn can_stage(disk: &mut dyn Disk) -> bool {
    layout(disk).is_ok_and(|l| l.state.is_some() && l.systems[1].is_some())
}

/// Escribe `volume` en el sistema libre y lo deja a prueba para el siguiente
/// arranque. `false`, sin escribir, si el disco no admite pruebas.
pub fn stage(disk: &mut dyn Disk, volume: &[u8]) -> Result<bool, InstallError> {
    let layout = layout(disk)?;
    let (Some(state), Some(_)) = (layout.state, layout.systems[1]) else {
        return Ok(false);
    };
    fits(volume, layout.sectors)?;
    let spare = 1 - state.active;
    let idle = State {
        candidate: None,
        tried: false,
        ..state
    };
    // Mientras se escribe no hay nada que probar.
    write_state(disk, &idle)?;
    write_checked(disk, layout.system(spare)?, volume)?;
    write_state(
        disk,
        &State {
            candidate: Some(spare),
            ..idle
        },
    )?;
    Ok(true)
}

/// El sistema a prueba arrancó bien: pasa a ser el fijo. `false` si el disco no
/// tenía ninguna prueba en curso.
pub fn confirm(disk: &mut dyn Disk) -> Result<bool, InstallError> {
    let Some(state) = layout(disk)?.state else {
        return Ok(false);
    };
    let Some(candidate) = state.candidate.filter(|_| state.tried) else {
        return Ok(false);
    };
    write_state(
        disk,
        &State {
            active: candidate,
            candidate: None,
            tried: false,
        },
    )?;
    Ok(true)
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
        install(&mut disk, &VOLUME, Format::Fat32).unwrap();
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
        install(&mut disk, &VOLUME, Format::Fat32).unwrap();
        // El doble de lo que ocupa el volumen.
        assert_eq!(installed(&mut disk), Ok((2048, 8)));
        rewrite(&mut disk, &[9; SECTOR]).unwrap();
        assert_eq!(disk.data[2048 * SECTOR], 9);
        assert_eq!(
            rewrite(&mut disk, &[1; 9 * SECTOR]),
            Err(InstallError::TooSmall)
        );
    }

    #[test]
    fn installs_a_loader_and_two_systems() {
        let mut disk = Memory::new(16384);
        // Restos en el segundo hueco.
        disk.data[(4096 + 8) * SECTOR] = 7;
        install_slots(&mut disk, &[5; SECTOR], &VOLUME, Format::Fat32).unwrap();
        assert_eq!(installed(&mut disk), Ok((4096, 8)));
        assert_eq!(disk.data[2048 * SECTOR], 5);
        assert_eq!(disk.data[(4096 + 8) * SECTOR], 0);
        rewrite(&mut disk, &[9; SECTOR]).unwrap();
        assert_eq!(disk.data[4096 * SECTOR], 9);
        assert_eq!(disk.data[2048 * SECTOR], 5);
    }

    #[test]
    fn stages_an_update_and_confirms_it() {
        let mut disk = Memory::new(16384);
        install_slots(&mut disk, &[5; SECTOR], &VOLUME, Format::Fat32).unwrap();
        assert_eq!(confirm(&mut disk), Ok(false));
        assert_eq!(stage(&mut disk, &[9; SECTOR]), Ok(true));
        // Hasta confirmar, el fijo sigue siendo A.
        assert_eq!(installed(&mut disk), Ok((4096, 8)));
        assert_eq!(confirm(&mut disk), Ok(false));
        let mut sector = [0; SECTOR];
        disk.read(STATE_SECTOR, &mut sector).unwrap();
        let state = State::decode(&sector).unwrap();
        assert_eq!(state.candidate, Some(1));
        write_state(&mut disk, &boot_state::choose(state).1.unwrap()).unwrap();
        assert_eq!(confirm(&mut disk), Ok(true));
        assert_eq!(installed(&mut disk), Ok((4096 + 8, 8)));
    }

    #[test]
    fn leaves_the_rest_for_data_when_it_fits() {
        let formats = [Format::Exfat, Format::Fat32, Format::Ext4, Format::Ntfs];
        for (loader, format) in [false, true]
            .into_iter()
            .flat_map(|loader| formats.map(|format| (loader, format)))
        {
            let mut disk = Memory::new(120_000);
            let mut volume = VOLUME;
            volume[19..21].copy_from_slice(&4_u16.to_le_bytes());
            match loader {
                true => install_slots(&mut disk, &[5; SECTOR], &volume, format).unwrap(),
                false => install(&mut disk, &volume, format).unwrap(),
            }
            // La partición crece con el disco; el volumen, no.
            assert_eq!(installed(&mut disk).unwrap().1, 4);
            // La última partición se monta, se escribe y admite carpetas.
            let start = *crate::files::partitions(&mut disk).last().unwrap();
            macro_rules! keeps {
                ($module:ident) => {{
                    let data = crate::$module::open(&mut disk, start).unwrap();
                    data.write(&mut disk, b"note", b"kept").unwrap();
                    data.mkdir(&mut disk, b"N").unwrap();
                    // Actualizar el sistema no la toca.
                    rewrite(&mut disk, &[9; SECTOR]).unwrap();
                    assert_eq!(data.read(&mut disk, b"note", 16).unwrap().0, b"kept");
                }};
            }
            match format {
                Format::Exfat => keeps!(exfat),
                Format::Fat32 => keeps!(fat32),
                Format::Ext4 => keeps!(ext4),
                Format::Ntfs => keeps!(ntfs),
            }
            // Borrado, vuelve a servir; sin borrar, no.
            assert_eq!(check(&mut disk, SECTOR), Err(InstallError::NotEmpty));
            wipe(&mut disk).unwrap();
            assert_eq!(check(&mut disk, SECTOR), Ok(()));
        }
    }
    #[test]
    fn refuses_used_or_small_disks_and_detects_bad_writes() {
        for used in [0, 2047, 8191] {
            let mut disk = Memory::new(8192);
            disk.data[used * SECTOR + 9] = 1;
            let before = disk.data.clone();
            assert_eq!(
                install(&mut disk, &VOLUME, Format::Fat32),
                Err(InstallError::NotEmpty)
            );
            assert_eq!(disk.data, before, "no debe escribir nada");
        }
        let mut small = Memory::new(4096);
        assert_eq!(
            install(&mut small, &VOLUME, Format::Fat32),
            Err(InstallError::TooSmall)
        );
        let mut bad = Memory::new(8192);
        bad.broken = Some(PARTITION_START);
        assert_eq!(
            install(&mut bad, &VOLUME, Format::Fat32),
            Err(InstallError::Verify)
        );
        assert_eq!(bad.data[0], 0, "sin tabla si la copia falla");
    }
}
