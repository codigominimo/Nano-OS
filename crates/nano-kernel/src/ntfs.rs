//! NTFS sobre un [`Disk`]: listar, leer, escribir, crear y borrar archivos. Al
//! crear o borrar, el índice de la carpeta se rehace en bloques nuevos y solo
//! entonces se cambia. No escribe en un volumen sucio o con Windows hibernado.

use crate::install::Disk;
use alloc::{string::String, vec, vec::Vec};

const SECTOR: usize = 512;
const ROOT: u64 = 5;
const VOLUME: u64 = 3;
const BITMAP_FILE: u64 = 6;
const UPCASE: u64 = 10;
/// Los registros anteriores son del propio sistema de ficheros.
const FIRST_USER: u64 = 24;

const STANDARD_INFORMATION: u32 = 0x10;
const ATTRIBUTE_LIST: u32 = 0x20;
const FILE_NAME: u32 = 0x30;
const SECURITY_DESCRIPTOR: u32 = 0x50;
const BITMAP: u32 = 0xB0;
/// Lo más que ocupan las entradas de una carpeta que se quiera cambiar.
const DIRECTORY_BYTES: usize = 64 * 1024;
/// Los primeros registros se dejan al sistema.
const FIRST_FREE: u64 = 64;
const VOLUME_INFORMATION: u32 = 0x70;
const DATA: u32 = 0x80;
const INDEX_ROOT: u32 = 0x90;
const INDEX_ALLOCATION: u32 = 0xA0;
const END: u32 = 0xFFFF_FFFF;

/// Comprimido, cifrado o disperso.
const SPECIAL: u16 = 0x0001 | 0x4000 | 0x8000;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Disk,
    Corrupt,
    NotFound,
    Full,
    IsDirectory,
    Exists,
    NotEmpty,
    ReadOnly,
    Unsupported,
}

type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Volume {
    start: u64,
    per_cluster: u64,
    clusters: u64,
    mft: u64,
    mirror: u64,
    record: usize,
    index: usize,
}

pub struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: u64,
}

/// Registro, nombre, si es carpeta y tamaño.
type Child = (u64, Vec<u16>, bool, u64);

/// Un tramo de grupos seguidos; sin posición es un hueco.
#[derive(Clone, Copy)]
struct Run {
    first: Option<u64>,
    length: u64,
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

fn put16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(data: &mut [u8], at: usize, value: u64) {
    data[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Comprueba y deshace las marcas del final de cada sector.
fn unprotect(data: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    let (at, count) = (usize::from(u16_at(data, 4)), usize::from(u16_at(data, 6)));
    if data[..4] != *magic || count != data.len() / SECTOR + 1 || at + count * 2 > SECTOR - 2 {
        return Err(Error::Corrupt);
    }
    for i in 1..count {
        let end = i * SECTOR - 2;
        if data[end..end + 2] != data[at..at + 2] {
            return Err(Error::Corrupt);
        }
        data.copy_within(at + i * 2..at + i * 2 + 2, end);
    }
    Ok(())
}

/// Vuelve a poner las marcas, con un número nuevo, antes de escribir.
fn protect(data: &mut [u8]) {
    let (at, count) = (usize::from(u16_at(data, 4)), usize::from(u16_at(data, 6)));
    let number = match u16_at(data, at).wrapping_add(1) {
        0 | 0xFFFF => 1,
        n => n,
    };
    put16(data, at, number);
    for i in 1..count {
        let end = i * SECTOR - 2;
        data.copy_within(end..end + 2, at + i * 2);
        put16(data, end, number);
    }
}

/// Tamaño de un registro: en grupos o, si es negativo, como potencia de dos.
fn record_bytes(value: u8, cluster: u64) -> Option<usize> {
    let bytes = match value as i8 {
        n @ 1.. => u64::from(n as u8) * cluster,
        n => 1_u64.checked_shl(u32::from(n.unsigned_abs()))?,
    };
    (bytes.is_power_of_two() && (SECTOR as u64..=65536).contains(&bytes)).then_some(bytes as usize)
}

fn wide(name: &str) -> Vec<u8> {
    name.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Un registro con sus atributos, ya en orden de tipo.
fn assemble(number: u64, flags: u16, sequence: u16, parts: &[Vec<u8>]) -> Result<Vec<u8>> {
    const BYTES: usize = 1024;
    let mut record = vec![0; BYTES];
    record[..4].copy_from_slice(b"FILE");
    put16(&mut record, 4, 48);
    put16(&mut record, 6, (BYTES / SECTOR + 1) as u16);
    put16(&mut record, 16, sequence);
    put16(&mut record, 18, 1);
    put16(&mut record, 20, 56);
    put16(&mut record, 22, flags);
    put32(&mut record, 28, BYTES as u32);
    put32(&mut record, 44, number as u32);
    let mut at = 56;
    for (id, part) in parts.iter().enumerate() {
        if at + part.len() + 8 > BYTES {
            return Err(Error::Full);
        }
        record[at..at + part.len()].copy_from_slice(part);
        put16(&mut record, at + 14, id as u16);
        at += part.len();
    }
    put32(&mut record, at, END);
    put32(&mut record, 24, at as u32 + 8);
    put16(&mut record, 40, parts.len() as u16);
    Ok(record)
}

/// Todos pueden con todo; los permisos de Nano OS van aparte.
fn open_security() -> Vec<u8> {
    let administrators = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut value = vec![1, 0, 0x04, 0x80];
    for offset in [48_u32, 64, 0, 20] {
        value.extend(offset.to_le_bytes());
    }
    // Una lista con una entrada: «Everyone», control total y heredable.
    value.extend([2, 0, 28, 0, 1, 0, 0, 0]);
    value.extend([0, 3, 20, 0]);
    value.extend(0x001F_01FF_u32.to_le_bytes());
    value.extend([1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    value.extend(administrators);
    value.extend(administrators);
    value
}

/// La tabla `$AttrDef`: tipo, nombre, marcas y tamaños de cada atributo.
fn definitions() -> Vec<u8> {
    const ANY: u64 = u64::MAX;
    let known: [(u32, &str, u32, u64, u64); 14] = [
        (0x10, "$STANDARD_INFORMATION", 0x40, 48, 72),
        (0x20, "$ATTRIBUTE_LIST", 0x80, 0, ANY),
        (0x30, "$FILE_NAME", 0x42, 68, 578),
        (0x40, "$OBJECT_ID", 0x40, 0, 256),
        (0x50, "$SECURITY_DESCRIPTOR", 0x80, 0, ANY),
        (0x60, "$VOLUME_NAME", 0x40, 2, 256),
        (0x70, "$VOLUME_INFORMATION", 0x40, 12, 12),
        (0x80, "$DATA", 0, 0, ANY),
        (0x90, "$INDEX_ROOT", 0x40, 0, ANY),
        (0xA0, "$INDEX_ALLOCATION", 0x80, 0, ANY),
        (0xB0, "$BITMAP", 0x80, 0, ANY),
        (0xC0, "$SYMBOLIC_LINK", 0x80, 0, ANY),
        (0xD0, "$EA_INFORMATION", 0x40, 8, 8),
        (0xE0, "$EA", 0, 0, 65536),
    ];
    let mut table = vec![0; 16 * 160];
    for (entry, (kind, name, flags, least, most)) in table.chunks_mut(160).zip(known) {
        let name = wide(name);
        entry[..name.len()].copy_from_slice(&name);
        put32(entry, 128, kind);
        put32(entry, 140, flags);
        put64(entry, 144, least);
        put64(entry, 152, most);
    }
    table
}

/// La mayúscula de una unidad UTF-16, si es otra sola.
fn upper(unit: u16) -> u16 {
    let Some(c) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(one), None) => u16::try_from(u32::from(one)).unwrap_or(unit),
        _ => unit,
    }
}

/// Escribe `data` desde el grupo `cluster`, rellenando el último sector.
fn put_clusters(disk: &mut dyn Disk, start: u64, cluster: u64, data: &[u8]) -> Result<()> {
    let mut at = start + cluster * 8;
    for part in data.chunks(64 * 1024) {
        let mut whole = part.to_vec();
        whole.resize(part.len().next_multiple_of(SECTOR), 0);
        disk.write(at, &whole).map_err(|_| Error::Disk)?;
        at += (whole.len() / SECTOR) as u64;
    }
    Ok(())
}

/// Formatea como NTFS 1.2 los `sectors` desde `start`, con grupos de 4 KiB.
/// Windows lo pone al día solo al montarlo.
pub fn create(disk: &mut dyn Disk, start: u64, sectors: u64) -> Result<()> {
    const CLUSTER: u64 = 4096;
    const MIRROR: u64 = 2;
    const ATTRDEF: u64 = 3;
    const MFT: u64 = 4;
    const RECORDS: u64 = 64;
    const LOG: u64 = 20;
    const LOG_CLUSTERS: u64 = 512;
    const CASE: u64 = LOG + LOG_CLUSTERS;
    const MAP: u64 = CASE + 32;
    // Una fecha fija (2026): no hay reloj.
    const WHEN: u64 = 134_116_992_000_000_000;
    // El último sector guarda la copia del arranque.
    let clusters = sectors.saturating_sub(1) / 8;
    if clusters < 1024 {
        return Err(Error::Full);
    }
    let map_bytes = clusters.div_ceil(8).next_multiple_of(8);
    let used = MAP + map_bytes.div_ceil(CLUSTER);
    if used >= clusters {
        return Err(Error::Full);
    }

    // El mapa: ocupado lo del sistema y lo que sobra tras el último grupo.
    let mut chunk = vec![0_u8; 64 * 1024];
    let mut done = 0;
    while done < map_bytes {
        let part = (map_bytes - done).min(chunk.len() as u64) as usize;
        chunk.fill(0);
        let first = done * 8;
        for bit in first..first + part as u64 * 8 {
            if bit < used || bit >= clusters {
                chunk[((bit - first) / 8) as usize] |= 1 << (bit % 8);
            }
        }
        put_clusters(disk, start, MAP + done / CLUSTER, &chunk[..part])?;
        done += part as u64;
    }
    for first in 0..2_u32 {
        let table: Vec<u8> = (first * 0x8000..(first + 1) * 0x8000)
            .flat_map(|c| upper(c as u16).to_le_bytes())
            .collect();
        put_clusters(disk, start, CASE + u64::from(first) * 16, &table)?;
    }
    // El diario vacío es todo unos.
    let ones = vec![0xFF; 64 * 1024];
    for part in 0..LOG_CLUSTERS / 16 {
        put_clusters(disk, start, LOG + part * 16, &ones)?;
    }
    put_clusters(disk, start, ATTRDEF, &definitions())?;

    let run = |first: u64, length: u64| Run {
        first: Some(first),
        length,
    };
    let data = |first: u64, length: u64, size: u64| {
        outside(DATA, &[], &[run(first, length)], length * CLUSTER, size)
    };
    let empty = || inside(DATA, &[], &[], false);
    let security = open_security();
    let sequence = |number: u64| number.max(1) as u16;
    let information = |folder: bool| {
        let mut value = vec![0; 48];
        for at in [0, 8, 16, 24] {
            put64(&mut value, at, WHEN);
        }
        put32(&mut value, 32, if folder { 0 } else { 0x06 });
        inside(STANDARD_INFORMATION, &[], &value, false)
    };
    let key = |name: &str, folder: bool, size: u64| {
        let units = wide(name);
        let mut key = vec![0; 66 + units.len()];
        put64(&mut key, 0, ROOT | ROOT << 48);
        for at in [8, 16, 24, 32] {
            put64(&mut key, at, WHEN);
        }
        put64(&mut key, 40, size.next_multiple_of(CLUSTER));
        put64(&mut key, 48, size);
        put32(&mut key, 56, if folder { 0x1000_0006 } else { 0x06 });
        key[64] = (units.len() / 2) as u8;
        key[65] = 3;
        key[66..].copy_from_slice(&units);
        key
    };

    let table_bytes = RECORDS * 1024;
    let mut bad = outside(
        DATA,
        &wide("$Bad"),
        &[Run {
            first: None,
            length: clusters,
        }],
        clusters * CLUSTER,
        clusters * CLUSTER,
    );
    put64(&mut bad, 56, 0);
    let system: [(&str, u64, Vec<Vec<u8>>); 11] = [
        (
            "$MFT",
            table_bytes,
            vec![
                data(MFT, table_bytes / CLUSTER, table_bytes),
                inside(BITMAP, &[], &[0xFF, 0xFF, 0, 0, 0, 0, 0, 0], false),
            ],
        ),
        ("$MFTMirr", 4096, vec![data(MIRROR, 1, 4096)]),
        (
            "$LogFile",
            LOG_CLUSTERS * CLUSTER,
            vec![data(LOG, LOG_CLUSTERS, LOG_CLUSTERS * CLUSTER)],
        ),
        (
            "$Volume",
            0,
            vec![
                inside(0x60, &[], &wide("NANO DATA"), false),
                inside(
                    VOLUME_INFORMATION,
                    &[],
                    &[0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0],
                    false,
                ),
                empty(),
            ],
        ),
        ("$AttrDef", 2560, vec![data(ATTRDEF, 1, 2560)]),
        (".", 0, Vec::new()),
        ("$Bitmap", map_bytes, vec![data(MAP, used - MAP, map_bytes)]),
        ("$Boot", 8192, vec![data(0, 2, 8192)]),
        ("$BadClus", 0, vec![empty(), bad]),
        ("$Quota", 0, vec![empty()]),
        ("$UpCase", 32 * CLUSTER, vec![data(CASE, 32, 32 * CLUSTER)]),
    ];

    let mut table = Vec::new();
    let mut names = Vec::new();
    for (number, (name, size, content)) in (0..).zip(system) {
        let folder = number == ROOT;
        let key = key(name, folder, size);
        let mut parts = vec![information(folder), inside(FILE_NAME, &[], &key, true)];
        parts.push(inside(SECURITY_DESCRIPTOR, &[], &security, false));
        if folder {
            let mut head = [0; 16];
            put32(&mut head, 0, FILE_NAME);
            put32(&mut head, 4, 1);
            put32(&mut head, 8, CLUSTER as u32);
            head[12] = 1;
            let root = root_value(&head, &[], None);
            parts.push(inside(INDEX_ROOT, &wide("$I30"), &root, false));
        }
        parts.extend(content);
        let flags = if folder { 3 } else { 1 };
        table.push(assemble(number, flags, sequence(number), &parts)?);

        let mut entry = vec![0; (16 + key.len()).next_multiple_of(8)];
        put64(&mut entry, 0, number | u64::from(sequence(number)) << 48);
        let length = entry.len() as u16;
        put16(&mut entry, 8, length);
        put16(&mut entry, 10, key.len() as u16);
        entry[16..16 + key.len()].copy_from_slice(&key);
        let folded: Vec<u16> = name.encode_utf16().map(upper).collect();
        names.push((folded, entry));
    }
    // Del 11 al 15, reservados; hasta el final, libres.
    for number in 11..RECORDS {
        let reserved = number < 16;
        let parts = match reserved {
            true => vec![information(false), empty()],
            false => Vec::new(),
        };
        let flags = u16::from(reserved);
        table.push(assemble(number, flags, sequence(number), &parts)?);
    }
    let mut bytes = Vec::new();
    for record in &mut table {
        protect(record);
        bytes.extend_from_slice(record);
    }
    put_clusters(disk, start, MFT, &bytes)?;
    put_clusters(disk, start, MIRROR, &bytes[..4096])?;

    let mut boot = vec![0; 2 * CLUSTER as usize];
    boot[..11].copy_from_slice(b"\xEB\x52\x90NTFS    ");
    put16(&mut boot, 11, SECTOR as u16);
    boot[13] = 8;
    boot[21] = 0xF8;
    put16(&mut boot, 24, 63);
    put16(&mut boot, 26, 255);
    put32(&mut boot, 28, u32::try_from(start).unwrap_or(0));
    put32(&mut boot, 36, 0x0080_0080);
    put64(&mut boot, 40, sectors - 1);
    put64(&mut boot, 48, MFT);
    put64(&mut boot, 56, MIRROR);
    boot[64] = 0xF6; // registros de 2^10 bytes
    boot[68] = 1;
    put64(&mut boot, 72, start ^ 0x4E61_6E6F_4F53_0000);
    boot[510..512].copy_from_slice(&[0x55, 0xAA]);
    put_clusters(disk, start, 0, &boot)?;
    disk.write(start + sectors - 1, &boot[..SECTOR])
        .map_err(|_| Error::Disk)?;

    // El índice de la raíz, con el propio controlador.
    names.sort();
    let volume = open(disk, start).ok_or(Error::Corrupt)?;
    volume.rebuild(disk, ROOT, names.into_iter().map(|n| n.1).collect())
}

/// El volumen que empieza en `start`, si es NTFS con sectores de 512 bytes.
pub fn open(disk: &mut dyn Disk, start: u64) -> Option<Volume> {
    let mut boot = [0; SECTOR];
    disk.read(start, &mut boot).ok()?;
    if &boot[3..11] != b"NTFS    " || boot[510..] != [0x55, 0xAA] || u16_at(&boot, 11) != 512 {
        return None;
    }
    let per_cluster = match boot[13] {
        n @ ..=0x80 => u64::from(n),
        n => 1_u64.checked_shl(256 - u32::from(n))?,
    };
    let sectors = u64_at(&boot, 40);
    if !per_cluster.is_power_of_two() || sectors > disk.sectors().saturating_sub(start) {
        return None;
    }
    let cluster = per_cluster * SECTOR as u64;
    let volume = Volume {
        start,
        per_cluster,
        clusters: sectors / per_cluster,
        mft: u64_at(&boot, 48),
        mirror: u64_at(&boot, 56),
        record: record_bytes(boot[64], cluster)?,
        index: record_bytes(boot[68], cluster)?,
    };
    (volume.mft < volume.clusters).then_some(volume)
}

/// Los atributos de un registro: desplazamiento y tipo.
fn attributes(record: &[u8]) -> Result<Vec<(usize, u32)>> {
    let mut found = Vec::new();
    let mut at = usize::from(u16_at(record, 20));
    loop {
        if at + 8 > record.len() {
            return Err(Error::Corrupt);
        }
        let kind = u32_at(record, at);
        if kind == END {
            return Ok(found);
        }
        let length = u32_at(record, at + 4) as usize;
        if length < 24 || !length.is_multiple_of(8) || at + length > record.len() {
            return Err(Error::Corrupt);
        }
        found.push((at, kind));
        at += length;
    }
}

/// El atributo de ese tipo sin nombre, o el de índice de nombres (`$I30`).
fn attribute(record: &[u8], kind: u32) -> Result<Option<&[u8]>> {
    let indexed = kind == INDEX_ROOT || kind == INDEX_ALLOCATION || kind == BITMAP;
    for (at, found) in attributes(record)? {
        let length = u32_at(record, at + 4) as usize;
        if found == kind && (indexed || record[at + 9] == 0) {
            return Ok(Some(&record[at..at + length]));
        }
    }
    Ok(None)
}

/// El contenido de un atributo que cabe en el registro.
fn value(attribute: &[u8]) -> Result<&[u8]> {
    let (length, at) = (u32_at(attribute, 16) as usize, u16_at(attribute, 20));
    attribute
        .get(usize::from(at)..usize::from(at) + length)
        .ok_or(Error::Corrupt)
}

/// La lista de tramos de un atributo que no cabe en el registro.
fn runs(attribute: &[u8]) -> Result<Vec<Run>> {
    let mut data = attribute
        .get(usize::from(u16_at(attribute, 32))..)
        .ok_or(Error::Corrupt)?;
    let mut runs = Vec::new();
    let mut at = 0_i64;
    while let Some((&header, rest)) = data.split_first() {
        if header == 0 {
            break;
        }
        let (length, offset) = (usize::from(header & 15), usize::from(header >> 4));
        if length == 0 || length > 8 || offset > 8 || rest.len() < length + offset {
            return Err(Error::Corrupt);
        }
        let number = |bytes: &[u8]| bytes.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b));
        let first = if offset == 0 {
            None
        } else {
            // La posición es relativa a la anterior y tiene signo.
            let shift = 64 - 8 * offset as u32;
            at += (number(&rest[length..length + offset]) << shift) as i64 >> shift;
            Some(u64::try_from(at).map_err(|_| Error::Corrupt)?)
        };
        runs.push(Run {
            first,
            length: number(&rest[..length]),
        });
        data = &rest[length + offset..];
    }
    Ok(runs)
}

fn encode(runs: &[Run]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut previous = 0_i64;
    for run in runs {
        let delta = run.first.map(|first| {
            let delta = first as i64 - previous;
            previous = first as i64;
            delta
        });
        // Los bytes justos para conservar el signo.
        let size = |value: i64| {
            (1..8)
                .find(|&n| value << (64 - 8 * n) >> (64 - 8 * n) == value)
                .unwrap_or(8)
        };
        let length = size(run.length as i64);
        let offset = delta.map_or(0, size);
        data.push((offset << 4 | length) as u8);
        data.extend_from_slice(&run.length.to_le_bytes()[..length]);
        data.extend_from_slice(&delta.unwrap_or(0).to_le_bytes()[..offset]);
    }
    data.push(0);
    data
}

/// Los tramos de una lista de grupos.
fn group(clusters: &[u64]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for &cluster in clusters {
        match runs.last_mut() {
            Some(run) if run.first.map(|f| f + run.length) == Some(cluster) => run.length += 1,
            _ => runs.push(Run {
                first: Some(cluster),
                length: 1,
            }),
        }
    }
    runs
}

/// Las unidades UTF-16 del nombre de una clave `$FILE_NAME`.
fn units(key: &[u8]) -> Vec<u16> {
    let name = key[66..66 + usize::from(key[64]) * 2].as_chunks::<2>().0;
    name.iter().map(|&c| u16::from_le_bytes(c)).collect()
}

/// Un atributo dentro del registro.
fn inside(kind: u32, name: &[u8], content: &[u8], indexed: bool) -> Vec<u8> {
    let at = (24 + name.len()).next_multiple_of(8);
    let mut attribute = vec![0; (at + content.len()).next_multiple_of(8)];
    put32(&mut attribute, 0, kind);
    let length = attribute.len() as u32;
    put32(&mut attribute, 4, length);
    attribute[9] = (name.len() / 2) as u8;
    put16(&mut attribute, 10, 24);
    put32(&mut attribute, 16, content.len() as u32);
    put16(&mut attribute, 20, at as u16);
    attribute[22] = u8::from(indexed);
    attribute[24..24 + name.len()].copy_from_slice(name);
    attribute[at..at + content.len()].copy_from_slice(content);
    attribute
}

/// Un atributo cuyos datos van en `runs`.
fn outside(kind: u32, name: &[u8], runs: &[Run], allocated: u64, size: u64) -> Vec<u8> {
    let encoded = encode(runs);
    let at = (64 + name.len()).next_multiple_of(8);
    let mut attribute = vec![0; (at + encoded.len()).next_multiple_of(8)];
    put32(&mut attribute, 0, kind);
    let length = attribute.len() as u32;
    put32(&mut attribute, 4, length);
    attribute[8] = 1;
    attribute[9] = (name.len() / 2) as u8;
    put16(&mut attribute, 10, 64);
    // El último grupo virtual; -1 si no hay ninguno.
    let clusters: u64 = runs.iter().map(|r| r.length).sum();
    put64(&mut attribute, 24, clusters.wrapping_sub(1));
    put16(&mut attribute, 32, at as u16);
    put64(&mut attribute, 40, allocated);
    put64(&mut attribute, 48, size);
    put64(&mut attribute, 56, size);
    attribute[64..64 + name.len()].copy_from_slice(name);
    attribute[at..at + encoded.len()].copy_from_slice(&encoded);
    attribute
}

/// El registro con `new` en el sitio del atributo de su tipo, o insertado en
/// orden. Conserva el número del sustituido o toma el siguiente libre.
fn set_attribute(record: &[u8], new: &[u8]) -> Result<Vec<u8>> {
    let kind = u32_at(new, 0);
    let used = u32_at(record, 24) as usize;
    if used > record.len() || used < 8 {
        return Err(Error::Corrupt);
    }
    let found = attributes(record)?;
    let same = found.iter().find(|a| a.1 == kind);
    let (at, old) = match same {
        Some(&(at, _)) => (at, u32_at(record, at + 4) as usize),
        None => {
            let after = found.iter().find(|a| a.1 > kind);
            (after.map_or(used - 8, |a| a.0), 0)
        }
    };
    if used - old + new.len() > record.len() || at + old > used {
        return Err(Error::Full);
    }
    let mut changed = [&record[..at], new, &record[at + old..used]].concat();
    let total = changed.len() as u32;
    changed.resize(record.len(), 0);
    put32(&mut changed, 24, total);
    if same.is_some() {
        changed[at + 14..at + 16].copy_from_slice(&record[at + 14..at + 16]);
    } else {
        let id = u16_at(record, 40);
        put16(&mut changed, at + 14, id);
        put16(&mut changed, 40, id + 1);
    }
    Ok(changed)
}

/// Lo que ocupan unas entradas con su hijo, sin la de cierre.
fn size_of(entries: &[(Vec<u8>, Option<u64>)]) -> usize {
    entries
        .iter()
        .map(|(e, child)| e.len() + child.map_or(0, |_| 8))
        .sum()
}

/// Las entradas de un nodo seguidas, con la de cierre.
fn node_bytes(entries: &[(Vec<u8>, Option<u64>)], end: Option<u64>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut last = vec![0; 16];
    put16(&mut last, 12, 2);
    let all = entries.iter().map(|(e, c)| (e, *c)).chain([(&last, end)]);
    for (entry, child) in all {
        let start = bytes.len();
        bytes.extend_from_slice(entry);
        if let Some(vcn) = child {
            bytes.extend_from_slice(&vcn.to_le_bytes());
            bytes[start + 12] |= 1;
        }
        let length = (bytes.len() - start) as u16;
        put16(&mut bytes, start + 8, length);
    }
    bytes
}

/// El contenido de `$INDEX_ROOT`, con la cabecera que ya tenía.
fn root_value(head: &[u8], entries: &[(Vec<u8>, Option<u64>)], end: Option<u64>) -> Vec<u8> {
    let body = node_bytes(entries, end);
    let mut value = head.to_vec();
    value.resize(32, 0);
    put32(&mut value, 16, 16);
    put32(&mut value, 20, 16 + body.len() as u32);
    put32(&mut value, 24, 16 + body.len() as u32);
    value[28] = u8::from(end.is_some());
    value.extend(body);
    value
}

/// Un bloque de índice libre, ni usado antes ni en esta vuelta.
fn free_block(used: &mut Vec<u8>) -> Result<usize> {
    let block = (0..DIRECTORY_BYTES)
        .find(|&n| used.get(n / 8).is_none_or(|b| b & 1 << (n % 8) == 0))
        .ok_or(Error::Full)?;
    used.resize(used.len().max((block / 8 + 1).next_multiple_of(8)), 0);
    used[block / 8] |= 1 << (block % 8);
    Ok(block)
}

fn index_block(
    size: usize,
    vcn: u64,
    entries: &[(Vec<u8>, Option<u64>)],
    end: Option<u64>,
) -> Vec<u8> {
    let mut block = vec![0; size];
    block[..4].copy_from_slice(b"INDX");
    let count = size / SECTOR + 1;
    let at = (40 + count * 2).next_multiple_of(8);
    put16(&mut block, 4, 40);
    put16(&mut block, 6, count as u16);
    put64(&mut block, 16, vcn);
    let body = node_bytes(entries, end);
    put32(&mut block, 24, at as u32 - 24);
    put32(&mut block, 28, (at - 24 + body.len()) as u32);
    put32(&mut block, 32, size as u32 - 24);
    block[36] = u8::from(end.is_some());
    block[at..at + body.len()].copy_from_slice(&body);
    block
}

impl Volume {
    pub fn bytes(&self) -> u64 {
        self.clusters * self.cluster_bytes()
    }

    fn cluster_bytes(&self) -> u64 {
        self.per_cluster * SECTOR as u64
    }

    /// El sector del disco que guarda el sector `index` de unos tramos.
    fn sector(&self, runs: &[Run], index: u64) -> Result<Option<u64>> {
        let mut cluster = index / self.per_cluster;
        for run in runs {
            if cluster < run.length {
                return match run.first {
                    Some(first) if first + run.length > self.clusters => Err(Error::Corrupt),
                    Some(first) => Ok(Some(
                        self.start
                            + (first + cluster) * self.per_cluster
                            + index % self.per_cluster,
                    )),
                    None => Ok(None),
                };
            }
            cluster -= run.length;
        }
        Err(Error::Corrupt)
    }

    /// Lee `data`, de sectores enteros, desde el byte `at` de unos tramos.
    fn read_at(&self, disk: &mut dyn Disk, runs: &[Run], at: u64, data: &mut [u8]) -> Result<()> {
        for (i, part) in data.chunks_mut(SECTOR).enumerate() {
            let mut sector = [0; SECTOR];
            if let Some(found) = self.sector(runs, at / SECTOR as u64 + i as u64)? {
                disk.read(found, &mut sector).map_err(|_| Error::Disk)?;
            }
            part.copy_from_slice(&sector[..part.len()]);
        }
        Ok(())
    }

    /// Escribe `data` rellenando con ceros el último sector.
    fn write_at(&self, disk: &mut dyn Disk, runs: &[Run], at: u64, data: &[u8]) -> Result<()> {
        for (i, part) in data.chunks(SECTOR).enumerate() {
            let mut sector = [0; SECTOR];
            sector[..part.len()].copy_from_slice(part);
            let found = self.sector(runs, at / SECTOR as u64 + i as u64)?;
            let found = found.ok_or(Error::Corrupt)?;
            disk.write(found, &sector).map_err(|_| Error::Disk)?;
        }
        Ok(())
    }

    /// Dónde está la tabla de registros, según su primer registro.
    fn table(&self, disk: &mut dyn Disk) -> Result<Vec<Run>> {
        let first = [Run {
            first: Some(self.mft),
            length: (self.record as u64).div_ceil(self.cluster_bytes()),
        }];
        let mut record = vec![0; self.record];
        self.read_at(disk, &first, 0, &mut record)?;
        unprotect(&mut record, b"FILE")?;
        runs(attribute(&record, DATA)?.ok_or(Error::Corrupt)?)
    }

    fn record(&self, disk: &mut dyn Disk, number: u64) -> Result<Vec<u8>> {
        let table = self.table(disk)?;
        let mut record = vec![0; self.record];
        self.read_at(disk, &table, number * self.record as u64, &mut record)?;
        unprotect(&mut record, b"FILE")?;
        // En uso y sin atributos repartidos en otros registros.
        if u16_at(&record, 22) & 1 == 0 {
            return Err(Error::Corrupt);
        }
        if attribute(&record, ATTRIBUTE_LIST)?.is_some() {
            return Err(Error::Unsupported);
        }
        Ok(record)
    }

    fn put_record(&self, disk: &mut dyn Disk, number: u64, record: &mut [u8]) -> Result<()> {
        let table = self.table(disk)?;
        protect(record);
        self.write_at(disk, &table, number * self.record as u64, record)?;
        // La copia cubre cuatro registros o, si es mayor, un grupo.
        let copied = (self.cluster_bytes() / self.record as u64).max(4);
        if number < copied {
            let clusters = (copied * self.record as u64).div_ceil(self.cluster_bytes());
            let mirror = [Run {
                first: Some(self.mirror),
                length: clusters,
            }];
            self.write_at(disk, &mirror, number * self.record as u64, record)?;
        }
        Ok(())
    }

    /// Recorre las entradas de un nodo del árbol y las de sus hijos.
    fn node(
        &self,
        disk: &mut dyn Disk,
        header: &[u8],
        allocation: &[Run],
        depth: u32,
        visit: &mut dyn FnMut(u64, u16, &[u8]),
    ) -> Result<()> {
        let mut at = u32_at(header, 0) as usize;
        let used = u32_at(header, 4) as usize;
        while at + 16 <= used.min(header.len()) {
            let length = usize::from(u16_at(header, at + 8));
            let flags = u16_at(header, at + 12);
            if length < 16 || at + length > header.len() || depth > 16 {
                return Err(Error::Corrupt);
            }
            let entry = &header[at..at + length];
            if flags & 1 != 0 {
                let vcn = u64_at(entry, length - 8);
                // En grupos; en sectores si un bloque es menor que un grupo.
                let unit = if self.index as u64 >= self.cluster_bytes() {
                    self.cluster_bytes()
                } else {
                    SECTOR as u64
                };
                let mut block = vec![0; self.index];
                self.read_at(disk, allocation, vcn * unit, &mut block)?;
                unprotect(&mut block, b"INDX")?;
                self.node(disk, &block[24..], allocation, depth + 1, visit)?;
            }
            if flags & 2 != 0 {
                return Ok(());
            }
            let key = usize::from(u16_at(entry, 10));
            if key < 66 || 16 + key > length || 66 + usize::from(entry[80]) * 2 > key {
                return Err(Error::Corrupt);
            }
            let reference = u64_at(entry, 0);
            visit(
                reference & 0xFFFF_FFFF_FFFF,
                (reference >> 48) as u16,
                &entry[16..16 + key],
            );
            at += length;
        }
        Err(Error::Corrupt)
    }

    /// Las entradas de una carpeta: registro, nombre, si es carpeta y tamaño.
    fn entries(&self, disk: &mut dyn Disk, number: u64) -> Result<Vec<Child>> {
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 == 0 {
            return Err(Error::NotFound);
        }
        let root = value(attribute(&record, INDEX_ROOT)?.ok_or(Error::Corrupt)?)?;
        let allocation = match attribute(&record, INDEX_ALLOCATION)? {
            Some(found) => runs(found)?,
            None => Vec::new(),
        };
        let mut entries = Vec::new();
        let mut visit = |reference, _, key: &[u8]| {
            // El nombre corto de DOS repite al largo.
            if key[65] == 2 || reference < FIRST_USER {
                return;
            }
            let name = key[66..66 + usize::from(key[64]) * 2].as_chunks::<2>().0;
            let name = name.iter().map(|&c| u16::from_le_bytes(c)).collect();
            let directory = u32_at(key, 56) & 0x1000_0000 != 0;
            entries.push((reference, name, directory, u64_at(key, 48)));
        };
        self.node(disk, &root[16..], &allocation, 0, &mut visit)?;
        Ok(entries)
    }

    /// El nombre en mayúsculas según la tabla del volumen.
    fn fold(&self, disk: &mut dyn Disk, name: &[u16]) -> Result<Vec<u16>> {
        let record = self.record(disk, UPCASE)?;
        let table = runs(attribute(&record, DATA)?.ok_or(Error::Corrupt)?)?;
        let mut loaded = (u64::MAX, [0; SECTOR]);
        let mut folded = Vec::new();
        for &c in name {
            let at = u64::from(c) / 256 * SECTOR as u64;
            if loaded.0 != at {
                self.read_at(disk, &table, at, &mut loaded.1)?;
                loaded.0 = at;
            }
            folded.push(u16_at(&loaded.1, usize::from(c % 256) * 2));
        }
        Ok(folded)
    }

    /// El registro de `path` y el de la carpeta que lo contiene.
    fn lookup(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<(u64, u64)> {
        let (mut parent, mut number) = (ROOT, ROOT);
        let path = core::str::from_utf8(path).map_err(|_| Error::NotFound)?;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let wanted: Vec<u16> = part.encode_utf16().collect();
            let wanted = self.fold(disk, &wanted)?;
            let mut found = None;
            for (reference, name, ..) in self.entries(disk, number)? {
                if name.len() == wanted.len() && self.fold(disk, &name)? == wanted {
                    found = Some(reference);
                    break;
                }
            }
            (parent, number) = (number, found.ok_or(Error::NotFound)?);
        }
        Ok((parent, number))
    }

    pub fn list(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<Vec<Entry>> {
        let (_, number) = self.lookup(disk, path)?;
        let entries = self.entries(disk, number)?.into_iter();
        Ok(entries
            .map(|(_, name, directory, size)| Entry {
                name: String::from_utf16_lossy(&name),
                directory,
                size,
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
        let (_, number) = self.lookup(disk, path)?;
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 != 0 {
            return Err(Error::IsDirectory);
        }
        let data = attribute(&record, DATA)?.ok_or(Error::NotFound)?;
        if u16_at(data, 12) & SPECIAL & !0x8000 != 0 {
            return Err(Error::Unsupported);
        }
        if data[8] == 0 {
            let value = value(data)?;
            let from = usize::try_from(offset).map_or(value.len(), |o| o.min(value.len()));
            let part = &value[from..];
            return Ok((part[..part.len().min(limit)].to_vec(), value.len() as u64));
        }
        let (size, initialized) = (u64_at(data, 48), u64_at(data, 56));
        let offset = offset.min(size);
        let wanted = (limit as u64).min(size - offset) as usize;
        // Se lee desde el sector que contiene `offset`.
        let skip = (offset % SECTOR as u64) as usize;
        let start = offset - skip as u64;
        let mut content = Vec::new();
        content
            .try_reserve_exact(skip + wanted)
            .map_err(|_| Error::Full)?;
        content.resize(skip + wanted, 0);
        // Lo no inicializado se lee como ceros.
        let stored = (offset + wanted as u64)
            .min(initialized)
            .saturating_sub(start) as usize;
        self.read_at(disk, &runs(data)?, start, &mut content[..stored])?;
        content.drain(..skip.min(content.len()));
        Ok((content, size))
    }

    /// Ni sucio ni con Windows hibernado: si no, escribir corrompe.
    fn writable(&self, disk: &mut dyn Disk) -> Result<()> {
        let record = self.record(disk, VOLUME)?;
        let information = attribute(&record, VOLUME_INFORMATION)?.ok_or(Error::Corrupt)?;
        if u16_at(value(information)?, 10) & 1 != 0 {
            return Err(Error::ReadOnly);
        }
        match self.read(disk, b"hiberfil.sys", SECTOR) {
            Ok((start, _))
                if start
                    .get(..4)
                    .is_some_and(|s| s.eq_ignore_ascii_case(b"hibr")) =>
            {
                Err(Error::ReadOnly)
            }
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn bitmap(&self, disk: &mut dyn Disk) -> Result<Vec<Run>> {
        let record = self.record(disk, BITMAP_FILE)?;
        runs(attribute(&record, DATA)?.ok_or(Error::Corrupt)?)
    }

    fn mark(&self, disk: &mut dyn Disk, clusters: &[u64], used: bool) -> Result<()> {
        let map = self.bitmap(disk)?;
        for &cluster in clusters {
            if cluster >= self.clusters {
                return Err(Error::Corrupt);
            }
            let at = cluster / 8 / SECTOR as u64 * SECTOR as u64;
            let mut sector = [0; SECTOR];
            self.read_at(disk, &map, at, &mut sector)?;
            let (byte, bit) = ((cluster / 8) as usize % SECTOR, 1 << (cluster % 8));
            if (sector[byte] & bit != 0) == used {
                return Err(Error::Corrupt);
            }
            sector[byte] ^= bit;
            self.write_at(disk, &map, at, &sector)?;
        }
        Ok(())
    }

    fn allocate(&self, disk: &mut dyn Disk, count: u64) -> Result<Vec<u64>> {
        let map = self.bitmap(disk)?;
        let mut found = Vec::new();
        let mut sector = [0; SECTOR];
        for cluster in 0..self.clusters {
            if found.len() as u64 == count {
                break;
            }
            if cluster % (SECTOR as u64 * 8) == 0 {
                self.read_at(disk, &map, cluster / 8, &mut sector)?;
            }
            if sector[(cluster / 8) as usize % SECTOR] & 1 << (cluster % 8) == 0 {
                found.push(cluster);
            }
        }
        if (found.len() as u64) < count {
            return Err(Error::Full);
        }
        self.mark(disk, &found, true)?;
        Ok(found)
    }

    /// Cambia los tamaños que la carpeta guarda junto al nombre.
    fn resize_entries(
        &self,
        disk: &mut dyn Disk,
        parent: u64,
        number: u64,
        allocated: u64,
        size: u64,
    ) -> Result<()> {
        let patch = |header: &mut [u8]| {
            let mut at = u32_at(header, 0) as usize;
            let used = (u32_at(header, 4) as usize).min(header.len());
            let mut changed = false;
            while at + 16 <= used {
                let length = usize::from(u16_at(header, at + 8));
                if length < 16 || at + length > header.len() || u16_at(header, at + 12) & 2 != 0 {
                    break;
                }
                if u64_at(header, at) & 0xFFFF_FFFF_FFFF == number && length >= 16 + 66 {
                    put64(header, at + 16 + 40, allocated);
                    put64(header, at + 16 + 48, size);
                    changed = true;
                }
                at += length;
            }
            changed
        };
        let mut record = self.record(disk, parent)?;
        let (at, _) = attributes(&record)?
            .into_iter()
            .find(|a| a.1 == INDEX_ROOT)
            .ok_or(Error::Corrupt)?;
        let header = at + usize::from(u16_at(&record, at + 20)) + 16;
        let end = at + u32_at(&record, at + 4) as usize;
        if patch(&mut record[header..end]) {
            self.put_record(disk, parent, &mut record)?;
        }
        let Some(found) = attribute(&record, INDEX_ALLOCATION)? else {
            return Ok(());
        };
        let (allocation, length) = (runs(found)?, u64_at(found, 48));
        for block in 0..length / self.index as u64 {
            let at = block * self.index as u64;
            let mut data = vec![0; self.index];
            self.read_at(disk, &allocation, at, &mut data)?;
            // Los bloques sin usar no tienen firma.
            if unprotect(&mut data, b"INDX").is_ok() && patch(&mut data[24..]) {
                protect(&mut data);
                self.write_at(disk, &allocation, at, &data)?;
            }
        }
        Ok(())
    }

    /// Los tramos, el tamaño reservado y los bytes de un atributo externo.
    fn extent(&self, record: &[u8], kind: u32) -> Result<(Vec<Run>, u64)> {
        match attribute(record, kind)? {
            Some(found) if found[8] != 0 => Ok((runs(found)?, u64_at(found, 48))),
            Some(_) => Err(Error::Unsupported),
            None => Ok((Vec::new(), 0)),
        }
    }

    /// Reserva grupos y los añade al final de unos tramos.
    fn extend(&self, disk: &mut dyn Disk, runs: &mut Vec<Run>, count: u64) -> Result<()> {
        let mut clusters: Vec<u64> = runs
            .iter()
            .filter_map(|run| run.first.map(|first| first..first + run.length))
            .flatten()
            .collect();
        clusters.extend(self.allocate(disk, count)?);
        *runs = group(&clusters);
        Ok(())
    }

    /// Un registro libre, ya marcado, y el número de secuencia que le toca.
    fn new_record(&self, disk: &mut dyn Disk) -> Result<(u64, u16)> {
        let mut master = self.record(disk, 0)?;
        let (mut table, size) = self.extent(&master, DATA)?;
        let records = size / self.record as u64;
        let bits = attribute(&master, BITMAP)?.ok_or(Error::Corrupt)?;
        let resident = bits[8] == 0;
        let (mut map, mut used) = if resident {
            (Vec::new(), value(bits)?.to_vec())
        } else {
            let (map, length) = self.extent(&master, BITMAP)?;
            let mut used = vec![0; usize::try_from(length).map_err(|_| Error::Full)?];
            if used.len() > DIRECTORY_BYTES {
                return Err(Error::Unsupported);
            }
            self.read_at(disk, &map, 0, &mut used)?;
            (map, used)
        };
        let taken = |used: &[u8], n: u64| {
            used.get(n as usize / 8)
                .is_some_and(|b| b & 1 << (n % 8) != 0)
        };
        let number = (FIRST_FREE..records)
            .find(|&n| !taken(&used, n))
            .unwrap_or(records.max(FIRST_FREE));
        // La tabla crece de dieciséis en dieciséis registros.
        let wanted = if number < records {
            records
        } else {
            (number + 16).next_multiple_of(8)
        };
        if wanted > records {
            let cluster = self.cluster_bytes();
            let have: u64 = table.iter().map(|r| r.length).sum();
            let need = (wanted * self.record as u64).div_ceil(cluster);
            if need > have {
                self.extend(disk, &mut table, need - have)?;
            }
            for n in records..wanted {
                let mut blank = self.blank(n, 0, 1);
                protect(&mut blank);
                self.write_at(disk, &table, n * self.record as u64, &blank)?;
            }
        }
        let length = (wanted.div_ceil(8) as usize)
            .next_multiple_of(8)
            .max(used.len());
        used.resize(length, 0);
        used[number as usize / 8] |= 1 << (number % 8);
        if resident {
            master = set_attribute(&master, &inside(BITMAP, &[], &used, false))?;
        } else {
            let cluster = self.cluster_bytes();
            let have: u64 = map.iter().map(|r| r.length).sum();
            let need = (length as u64).div_ceil(cluster);
            if need > have {
                self.extend(disk, &mut map, need - have)?;
            }
            self.write_at(disk, &map, 0, &used)?;
            let allocated = map.iter().map(|r| r.length).sum::<u64>() * cluster;
            let new = outside(BITMAP, &[], &map, allocated, length as u64);
            master = set_attribute(&master, &new)?;
        }
        if wanted > records {
            let allocated = table.iter().map(|r| r.length).sum::<u64>() * self.cluster_bytes();
            let new = outside(DATA, &[], &table, allocated, wanted * self.record as u64);
            master = set_attribute(&master, &new)?;
        }
        self.put_record(disk, 0, &mut master)?;
        let mut old = vec![0; self.record];
        self.read_at(disk, &table, number * self.record as u64, &mut old)?;
        let sequence = if &old[..4] == b"FILE" {
            u16_at(&old, 16).max(1)
        } else {
            1
        };
        Ok((number, sequence))
    }

    /// Un registro sin atributos.
    fn blank(&self, number: u64, flags: u16, sequence: u16) -> Vec<u8> {
        let mut record = vec![0; self.record];
        record[..4].copy_from_slice(b"FILE");
        let count = self.record / SECTOR + 1;
        let first = (48 + count * 2).next_multiple_of(8);
        put16(&mut record, 4, 48);
        put16(&mut record, 6, count as u16);
        put16(&mut record, 16, sequence);
        put16(&mut record, 20, first as u16);
        put16(&mut record, 22, flags);
        put32(&mut record, 24, first as u32 + 8);
        put32(&mut record, 28, self.record as u32);
        put32(&mut record, 44, number as u32);
        put32(&mut record, first, END);
        record
    }

    /// Las entradas de una carpeta tal como están, sin sus hijos.
    fn raw_entries(&self, disk: &mut dyn Disk, record: &[u8]) -> Result<Vec<Vec<u8>>> {
        let root = value(attribute(record, INDEX_ROOT)?.ok_or(Error::Corrupt)?)?;
        let (allocation, _) = self.extent(record, INDEX_ALLOCATION)?;
        let mut entries = Vec::new();
        let mut bytes = 0;
        let mut visit = |reference: u64, sequence: u16, key: &[u8]| {
            let length = (16 + key.len()).next_multiple_of(8);
            bytes += length;
            if bytes <= DIRECTORY_BYTES {
                let mut entry = vec![0; length];
                put64(&mut entry, 0, reference | u64::from(sequence) << 48);
                put16(&mut entry, 8, length as u16);
                put16(&mut entry, 10, key.len() as u16);
                entry[16..16 + key.len()].copy_from_slice(key);
                entries.push(entry);
            }
        };
        self.node(disk, &root[16..], &allocation, 0, &mut visit)?;
        match bytes > DIRECTORY_BYTES {
            true => Err(Error::Unsupported),
            false => Ok(entries),
        }
    }

    /// El orden del índice: en mayúsculas y, a igualdad, tal cual.
    fn order(&self, disk: &mut dyn Disk, entry: &[u8]) -> Result<(Vec<u16>, Vec<u16>)> {
        let name = units(&entry[16..]);
        Ok((self.fold(disk, &name)?, name))
    }

    /// Sustituye el índice de `folder` por uno con `entries`, ya ordenadas. Los
    /// bloques nuevos se escriben antes de que el registro apunte a ellos.
    fn rebuild(&self, disk: &mut dyn Disk, folder: u64, entries: Vec<Vec<u8>>) -> Result<()> {
        let record = self.record(disk, folder)?;
        let (mut allocation, _) = self.extent(&record, INDEX_ALLOCATION)?;
        let former = match attribute(&record, BITMAP)? {
            Some(found) => value(found)?.to_vec(),
            None => Vec::new(),
        };
        let root = value(attribute(&record, INDEX_ROOT)?.ok_or(Error::Corrupt)?)?;
        let head = root[..16].to_vec();
        let name: Vec<u8> = "$I30".encode_utf16().flat_map(u16::to_le_bytes).collect();

        // ¿Caben todas dentro del registro?
        let flat: Vec<(Vec<u8>, Option<u64>)> = entries.into_iter().map(|e| (e, None)).collect();
        let whole = root_value(&head, &flat, None);
        if let Ok(mut changed) = set_attribute(&record, &inside(INDEX_ROOT, &name, &whole, false)) {
            if !former.is_empty() {
                let unused = vec![0; former.len()];
                changed = set_attribute(&changed, &inside(BITMAP, &name, &unused, false))?;
            }
            return self.put_record(disk, folder, &mut changed);
        }

        // Sitio para la raíz tras apartar los atributos de los bloques.
        let other =
            u32_at(&record, 24) as usize - attribute(&record, INDEX_ROOT)?.map_or(0, <[u8]>::len);
        let room = self
            .record
            .checked_sub(other + 24 + 8 + 16 + 16 + 24 + 120)
            .ok_or(Error::Full)?;
        let capacity = self.index - 64 - 24;
        let unit = if self.index as u64 >= self.cluster_bytes() {
            self.cluster_bytes()
        } else {
            SECTOR as u64
        };
        let mut used = former.clone();
        let mut fresh = Vec::new();
        let mut level = flat;
        let mut end = None;
        while size_of(&level) > room {
            let mut above = Vec::new();
            let mut rest = level.into_iter().peekable();
            let mut node = Vec::new();
            while let Some((entry, child)) = rest.next() {
                let fits = size_of(&node) + entry.len() + 8 <= capacity;
                let ends = rest.peek().is_none();
                // La que no cabe sube y separa; el último nodo se cierra con
                // el hijo que ya tenía este nivel.
                let (up, last) = if !fits {
                    (Some(entry), child)
                } else {
                    node.push((entry, child));
                    if !ends {
                        continue;
                    }
                    (None, end)
                };
                let block = free_block(&mut used)?;
                let vcn = block as u64 * self.index as u64 / unit;
                fresh.push((block, vcn, core::mem::take(&mut node), last));
                match up {
                    Some(entry) => {
                        above.push((entry, Some(vcn)));
                        if ends {
                            // Queda un nodo vacío que solo apunta al final.
                            let block = free_block(&mut used)?;
                            let vcn = block as u64 * self.index as u64 / unit;
                            fresh.push((block, vcn, Vec::new(), end));
                            end = Some(vcn);
                        }
                    }
                    None => end = Some(vcn),
                }
            }
            level = above;
        }
        let needed = fresh.iter().map(|f| f.0 + 1).max().unwrap_or(0) * self.index;
        let cluster = self.cluster_bytes();
        let have: u64 = allocation.iter().map(|r| r.length).sum::<u64>() * cluster;
        if needed as u64 > have {
            let more = (needed as u64 - have).div_ceil(cluster);
            self.extend(disk, &mut allocation, more)?;
        }
        for (block, vcn, node, last) in fresh {
            let mut data = index_block(self.index, vcn, &node, last);
            protect(&mut data);
            self.write_at(disk, &allocation, (block * self.index) as u64, &data)?;
        }
        let allocated = allocation.iter().map(|r| r.length).sum::<u64>() * cluster;
        let length =
            needed.max(attribute(&record, INDEX_ALLOCATION)?.map_or(0, |a| u64_at(a, 48) as usize));
        let root = root_value(&head, &level, end);
        // Los bits que había se sueltan: el índice nuevo no los usa.
        for (bit, old) in used.iter_mut().zip(&former) {
            *bit &= !old;
        }
        let mut changed = set_attribute(&record, &inside(INDEX_ROOT, &name, &root, false))?;
        let new = outside(
            INDEX_ALLOCATION,
            &name,
            &allocation,
            allocated,
            length as u64,
        );
        changed = set_attribute(&changed, &new)?;
        changed = set_attribute(&changed, &inside(BITMAP, &name, &used, false))?;
        self.put_record(disk, folder, &mut changed)
    }

    /// Crea un archivo vacío y devuelve su carpeta y su registro.
    fn create(&self, disk: &mut dyn Disk, path: &[u8], is_folder: bool) -> Result<(u64, u64)> {
        self.writable(disk)?;
        let cut = path.iter().rposition(|&b| b == b'/');
        let (folder, name) = cut.map_or((&path[..0], path), |at| (&path[..at], &path[at + 1..]));
        let name = core::str::from_utf8(name).map_err(|_| Error::Unsupported)?;
        let banned = |c: char| c < ' ' || "\"*/:<>?\\|".contains(c);
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.is_empty() || units.len() > 255 || name.contains(banned) {
            return Err(Error::Unsupported);
        }
        let (_, parent) = self.lookup(disk, folder)?;
        let above = self.record(disk, parent)?;
        if u16_at(&above, 22) & 2 == 0 {
            return Err(Error::NotFound);
        }
        let mut entries = self.raw_entries(disk, &above)?;
        let information =
            value(attribute(&above, STANDARD_INFORMATION)?.ok_or(Error::Corrupt)?)?.to_vec();
        let (number, sequence) = self.new_record(disk)?;

        // Las fechas y la seguridad son las de la carpeta: no hay reloj.
        let mut standard = vec![0; information.len()];
        for at in [0, 8, 16, 24] {
            standard[at..at + 8].copy_from_slice(&information[8..16]);
        }
        put32(&mut standard, 32, if is_folder { 0 } else { 0x20 });
        if information.len() >= 72 {
            standard[52..56].copy_from_slice(&information[52..56]);
        }
        let mut key = vec![0; 66 + units.len() * 2];
        put64(&mut key, 0, parent | u64::from(u16_at(&above, 16)) << 48);
        for at in [8, 16, 24, 32] {
            key[at..at + 8].copy_from_slice(&information[8..16]);
        }
        put32(&mut key, 56, if is_folder { 0x1000_0000 } else { 0x20 });
        key[64] = units.len() as u8;
        for (i, unit) in units.iter().enumerate() {
            put16(&mut key, 66 + i * 2, *unit);
        }
        let mut record = self.blank(number, if is_folder { 3 } else { 1 }, sequence);
        put16(&mut record, 18, 1);
        record = set_attribute(
            &record,
            &inside(STANDARD_INFORMATION, &[], &standard, false),
        )?;
        record = set_attribute(&record, &inside(FILE_NAME, &[], &key, true))?;
        if let Some(security) = attribute(&above, SECURITY_DESCRIPTOR)? {
            record = set_attribute(&record, security)?;
        }
        record = match is_folder {
            false => set_attribute(&record, &inside(DATA, &[], &[], false))?,
            true => set_attribute(&record, &self.empty_index())?,
        };
        self.put_record(disk, number, &mut record)?;

        let mut entry = vec![0; (16 + key.len()).next_multiple_of(8)];
        put64(&mut entry, 0, number | u64::from(sequence) << 48);
        let length = entry.len() as u16;
        put16(&mut entry, 8, length);
        put16(&mut entry, 10, key.len() as u16);
        entry[16..16 + key.len()].copy_from_slice(&key);
        let wanted = self.order(disk, &entry)?;
        let mut at = entries.len();
        for (i, other) in entries.iter().enumerate() {
            if self.order(disk, other)? > wanted {
                at = i;
                break;
            }
        }
        entries.insert(at, entry);
        if let Err(error) = self.rebuild(disk, parent, entries) {
            self.discard(disk, number)?;
            return Err(error);
        }
        Ok((parent, number))
    }

    /// Libera un registro y los grupos de todos sus atributos.
    fn discard(&self, disk: &mut dyn Disk, number: u64) -> Result<()> {
        let mut record = self.record(disk, number)?;
        let mut clusters = Vec::new();
        for (at, _) in attributes(&record)? {
            let found = &record[at..at + u32_at(&record, at + 4) as usize];
            if found[8] != 0 {
                for run in runs(found)? {
                    if let Some(first) = run.first {
                        clusters.extend(first..first + run.length);
                    }
                }
            }
        }
        let sequence = u16_at(&record, 16).wrapping_add(1).max(1);
        put16(&mut record, 16, sequence);
        put16(&mut record, 18, 0);
        put16(&mut record, 22, 0);
        self.put_record(disk, number, &mut record)?;
        self.mark(disk, &clusters, false)?;

        let master = self.record(disk, 0)?;
        let bits = attribute(&master, BITMAP)?.ok_or(Error::Corrupt)?;
        let (byte, bit) = (number / 8, 1 << (number % 8));
        if bits[8] == 0 {
            let mut used = value(bits)?.to_vec();
            used[byte as usize] &= !bit;
            let mut changed = set_attribute(&master, &inside(BITMAP, &[], &used, false))?;
            return self.put_record(disk, 0, &mut changed);
        }
        let (map, _) = self.extent(&master, BITMAP)?;
        let at = byte / SECTOR as u64 * SECTOR as u64;
        let mut sector = [0; SECTOR];
        self.read_at(disk, &map, at, &mut sector)?;
        sector[byte as usize % SECTOR] &= !bit;
        self.write_at(disk, &map, at, &sector)
    }

    pub fn remove(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        let (parent, number) = self.lookup(disk, path)?;
        if number < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        self.writable(disk)?;
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 != 0 {
            return Err(Error::IsDirectory);
        }
        self.unlink(disk, parent, number)
    }

    /// El índice de una carpeta sin nada: nombres por orden alfabético.
    fn empty_index(&self) -> Vec<u8> {
        let mut head = [0; 16];
        put32(&mut head, 0, FILE_NAME);
        put32(&mut head, 4, 1);
        put32(&mut head, 8, self.index as u32);
        head[12] = (self.index as u64 / self.cluster_bytes()).max(1) as u8;
        let name: Vec<u8> = "$I30".encode_utf16().flat_map(u16::to_le_bytes).collect();
        inside(INDEX_ROOT, &name, &root_value(&head, &[], None), false)
    }

    pub fn mkdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        match self.lookup(disk, path) {
            Ok(_) => Err(Error::Exists),
            Err(Error::NotFound) => self.create(disk, path, true).map(|_| ()),
            Err(error) => Err(error),
        }
    }

    pub fn rmdir(&self, disk: &mut dyn Disk, path: &[u8]) -> Result<()> {
        let (parent, number) = self.lookup(disk, path)?;
        if number < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        self.writable(disk)?;
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 == 0 {
            return Err(Error::NotFound);
        }
        if !self.raw_entries(disk, &record)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        self.unlink(disk, parent, number)
    }

    /// Quita un archivo o una carpeta vacía de su carpeta y libera lo suyo.
    fn unlink(&self, disk: &mut dyn Disk, parent: u64, number: u64) -> Result<()> {
        let record = self.record(disk, number)?;
        // Un enlace en otra carpeta: aún no se sabe quitar solo uno.
        for (at, kind) in attributes(&record)? {
            if kind == FILE_NAME {
                let key = value(&record[at..at + u32_at(&record, at + 4) as usize])?;
                if u64_at(key, 0) & 0xFFFF_FFFF_FFFF != parent {
                    return Err(Error::Unsupported);
                }
            }
        }
        let above = self.record(disk, parent)?;
        let mut entries = self.raw_entries(disk, &above)?;
        entries.retain(|e| u64_at(e, 0) & 0xFFFF_FFFF_FFFF != number);
        self.rebuild(disk, parent, entries)?;
        self.discard(disk, number)
    }
    /// Escribe `data` desde el byte `at`, conservando lo que comparte sector.
    fn patch(&self, disk: &mut dyn Disk, runs: &[Run], at: u64, data: &[u8]) -> Result<()> {
        let offset = (at % SECTOR as u64) as usize;
        let head = match offset {
            0 => 0,
            offset => data.len().min(SECTOR - offset),
        };
        if head > 0 {
            let mut sector = [0; SECTOR];
            self.read_at(disk, runs, at - offset as u64, &mut sector)?;
            sector[offset..offset + head].copy_from_slice(&data[..head]);
            self.write_at(disk, runs, at - offset as u64, &sector)?;
        }
        self.write_at(disk, runs, at + head as u64, &data[head..])
    }

    /// Añade `content` al final sin reescribir lo que ya había; si no existe,
    /// lo crea.
    pub fn append(&self, disk: &mut dyn Disk, path: &[u8], content: &[u8]) -> Result<()> {
        let (parent, number) = match self.lookup(disk, path) {
            Err(Error::NotFound) => return self.write(disk, path, content),
            other => other?,
        };
        if number < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        self.writable(disk)?;
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 != 0 {
            return Err(Error::IsDirectory);
        }
        let old = attribute(&record, DATA)?.ok_or(Error::Unsupported)?;
        if u16_at(old, 12) & SPECIAL != 0 {
            return Err(Error::Unsupported);
        }
        // Dentro del registro es pequeño: se rehace entero.
        if old[8] == 0 {
            let whole = [value(old)?, content].concat();
            return self.write(disk, path, &whole);
        }
        let (size, initialized) = (u64_at(old, 48), u64_at(old, 56));
        let id = u16_at(old, 14);
        let mut all = runs(old)?;
        let cluster = self.cluster_bytes();
        let total = size + content.len() as u64;
        let have: u64 = all.iter().map(|r| r.length).sum();
        let added = self.allocate(disk, total.div_ceil(cluster).saturating_sub(have))?;
        for run in group(&added) {
            match all.last_mut() {
                Some(last) if last.first.map(|f| f + last.length) == run.first => {
                    last.length += run.length;
                }
                _ => all.push(run),
            }
        }
        let allocated = (have + added.len() as u64) * cluster;
        let mut data = outside(DATA, &[], &all, allocated, total);
        put16(&mut data, 14, id);
        let changed = set_attribute(&record, &data).and_then(|changed| {
            // Lo que nunca se escribió pasa a ser ceros de verdad.
            let zeros = [0; SECTOR];
            let mut at = initialized;
            while at < size {
                let part = (size - at).min(SECTOR as u64 - at % SECTOR as u64);
                self.patch(disk, &all, at, &zeros[..part as usize])?;
                at += part;
            }
            self.patch(disk, &all, size, content)?;
            Ok(changed)
        });
        let mut changed = match changed {
            Ok(changed) => changed,
            Err(error) => {
                self.mark(disk, &added, false)?;
                return Err(error);
            }
        };
        self.put_record(disk, number, &mut changed)?;
        self.resize_entries(disk, parent, number, allocated, total)
    }
    /// Cambia el contenido de un archivo, que crea si no existe.
    pub fn write(&self, disk: &mut dyn Disk, path: &[u8], content: &[u8]) -> Result<()> {
        let (parent, number) = match self.lookup(disk, path) {
            Err(Error::NotFound) => self.create(disk, path, false)?,
            other => other?,
        };
        if number < FIRST_USER {
            return Err(Error::ReadOnly);
        }
        self.writable(disk)?;
        let record = self.record(disk, number)?;
        if u16_at(&record, 22) & 2 != 0 {
            return Err(Error::IsDirectory);
        }
        let old = attribute(&record, DATA)?.ok_or(Error::Unsupported)?;
        if u16_at(old, 12) & SPECIAL != 0 {
            return Err(Error::Unsupported);
        }
        let resident = old[8] == 0;
        let id = u16_at(old, 14);
        let former = if resident { Vec::new() } else { runs(old)? };

        // Pequeño y ya dentro del registro: se queda dentro.
        let mut resident_data = inside(DATA, &[], content, false);
        put16(&mut resident_data, 14, id);
        let size = content.len() as u64;
        let fits = resident
            .then(|| set_attribute(&record, &resident_data).ok())
            .flatten();

        let (mut record, allocated) = match fits {
            Some(changed) => (changed, size.next_multiple_of(8)),
            None => {
                let count = size.div_ceil(self.cluster_bytes());
                let clusters = self.allocate(disk, count)?;
                let new = group(&clusters);
                let allocated = count * self.cluster_bytes();
                let mut data = outside(DATA, &[], &new, allocated, size);
                put16(&mut data, 14, id);
                let changed = set_attribute(&record, &data).and_then(|changed| {
                    self.write_at(disk, &new, 0, content)?;
                    Ok(changed)
                });
                match changed {
                    Ok(changed) => (changed, allocated),
                    Err(error) => {
                        self.mark(disk, &clusters, false)?;
                        return Err(error);
                    }
                }
            }
        };
        self.put_record(disk, number, &mut record)?;
        let freed: Vec<u64> = former
            .iter()
            .filter_map(|run| run.first.map(|first| first..first + run.length))
            .flatten()
            .collect();
        self.mark(disk, &freed, false)?;
        self.resize_entries(disk, parent, number, allocated, size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::DiskError;

    #[test]
    fn formats_and_keeps_folders() {
        let sectors = 64 << 11;
        let mut disk = Image(vec![0xAA; (sectors + 2048) * 512]);
        create(&mut disk, 2048, sectors as u64).unwrap();
        let v = open(&mut disk, 2048).unwrap();
        assert!(v.list(&mut disk, b"").unwrap().is_empty());
        v.mkdir(&mut disk, b"N").unwrap();
        v.mkdir(&mut disk, b"N/etc").unwrap();
        assert_eq!(v.mkdir(&mut disk, b"n/ETC"), Err(Error::Exists));
        v.write(&mut disk, b"N/etc/note", b"kept").unwrap();
        assert_eq!(v.rmdir(&mut disk, b"N/etc"), Err(Error::NotEmpty));
        assert_eq!(v.read(&mut disk, b"N/etc/note", 10).unwrap().0, b"kept");
        v.mkdir(&mut disk, b"gone").unwrap();
        v.rmdir(&mut disk, b"gone").unwrap();
        let big = vec![7; 100_000];
        for i in 0..80 {
            let name = alloc::format!("N/file-number-{i:03}");
            v.write(&mut disk, name.as_bytes(), b"x").unwrap();
        }
        v.write(&mut disk, b"big.bin", &big).unwrap();
        assert_eq!(v.read(&mut disk, b"big.bin", 200_000).unwrap().0, big);
        assert_eq!(v.list(&mut disk, b"N").unwrap().len(), 81);
        if let Ok(path) = std::env::var("NANO_NTFS_MADE") {
            std::fs::write(path, &disk.0[2048 * 512..]).unwrap();
        }
    }

    #[test]
    fn run_lists_round_trip() {
        let runs_in = group(&[1000, 1001, 1002, 40, 41, 100_000]);
        let mut attribute = vec![0; 64];
        put16(&mut attribute, 32, 64);
        attribute.extend(encode(&runs_in));
        let back = runs(&attribute).unwrap();
        let pairs = |r: &[Run]| r.iter().map(|r| (r.first, r.length)).collect::<Vec<_>>();
        assert_eq!(pairs(&back), pairs(&runs_in));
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

    /// Con `NANO_NTFS_IMAGE` apuntando a una imagen que Linux haya llenado, la
    /// modifica para que se revise después.
    #[test]
    fn changes_a_real_image() {
        let Ok(path) = std::env::var("NANO_NTFS_IMAGE") else {
            return;
        };
        let mut disk = Image(std::fs::read(&path).unwrap());
        let v = open(&mut disk, 0).expect("volume");
        assert_eq!(v.read(&mut disk, b"SEED.TXT", 100).unwrap().0, b"seed\n");
        assert_eq!(v.list(&mut disk, b"many").unwrap().len(), 300);
        let big: Vec<u8> = (0..60_000).map(|i| i as u8).collect();
        // De dentro del registro a fuera, de fuera a dentro y vacío.
        v.write(&mut disk, b"seed.txt", &big).unwrap();
        v.write(&mut disk, b"linux.bin", b"written by nano\n")
            .unwrap();
        v.write(&mut disk, b"small.txt", b"tiny\n").unwrap();
        v.write(&mut disk, b"empty.bin", b"").unwrap();
        v.write(&mut disk, b"many/file-150", &big).unwrap();
        // Crear hasta que crezcan la tabla y los índices, y borrar la mitad.
        v.write(&mut disk, b"created.txt", b"new by nano\n")
            .unwrap();
        v.write(&mut disk, "Ñandú largo.bin".as_bytes(), &big)
            .unwrap();
        for i in 0..200 {
            let name = alloc::format!("many/a-rather-long-new-name-{i:03}");
            v.write(&mut disk, name.as_bytes(), b"y").unwrap();
        }
        for i in (0..300).step_by(2) {
            let name = alloc::format!("many/file-{}", i + 1);
            v.remove(&mut disk, name.as_bytes()).unwrap();
        }
        for i in (0..200).step_by(2) {
            let name = alloc::format!("many/a-rather-long-new-name-{i:03}");
            v.remove(&mut disk, name.as_bytes()).unwrap();
        }
        v.write(&mut disk, b"gone.bin", &big).unwrap();
        v.remove(&mut disk, b"GONE.BIN").unwrap();
        v.remove(&mut disk, b"empty.bin").unwrap();
        v.write(&mut disk, b"empty.bin", b"").unwrap();
        assert_eq!(v.list(&mut disk, b"many").unwrap().len(), 250);
        assert_eq!(v.read(&mut disk, b"seed.txt", 70_000).unwrap().0, big);
        // Trozos desde cualquier posición, también más allá del final.
        for at in [0, 1, 511, 512, 4097, 33_000, 59_999, 60_000, 70_000] {
            let from = at.min(big.len());
            let want = &big[from..(from + 5000).min(big.len())];
            let (got, _) = v
                .read_from(&mut disk, b"seed.txt", at as u64, 5000)
                .unwrap();
            assert_eq!(got, want, "desde {at}");
        }
        std::fs::write(&path, disk.0).unwrap();
    }
}
