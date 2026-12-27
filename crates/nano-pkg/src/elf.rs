//! Lo mínimo de ELF64 para colocar un controlador reubicable (PIE estático):
//! segmentos cargables y reubicaciones relativas a la base. La entrada puede
//! venir dañada: todo acceso se comprueba.

pub const AARCH64: u16 = 183;
pub const RISCV: u16 = 243;
pub const X86_64: u16 = 62;

use alloc::vec;
use alloc::vec::Vec;

const LOAD: u32 = 1;
const DYNAMIC: u32 = 2;
const PHDR_BYTES: usize = 56;

#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub address: u64,
    /// Bytes que ocupa en memoria.
    pub size: u64,
    file_offset: u64,
    file_size: u64,
    pub write: bool,
    pub execute: bool,
}

pub struct Image<'a> {
    file: &'a [u8],
    headers: &'a [u8],
    machine: u16,
    /// Punto de entrada respecto a la base.
    pub entry: u64,
}

fn half(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn long(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

/// Un ejecutable de dirección fija (`ET_EXEC`) como imagen de memoria, desde su
/// primer segmento: su base y sus bytes, ceros incluidos.
pub fn flatten(file: &[u8], machine: u16) -> Option<(u64, Vec<u8>)> {
    let image = parse_type(file, machine, 2)?;
    let base = image.segments().map(|s| s.address).min()?;
    let size = usize::try_from(image.size()?.checked_sub(base)?).ok()?;
    if size > 16 << 20 {
        return None;
    }
    let mut memory = vec![0; size];
    for segment in image.segments() {
        let source = image.content(segment)?;
        let to = usize::try_from(segment.address - base).ok()?;
        memory
            .get_mut(to..to.checked_add(source.len())?)?
            .copy_from_slice(source);
    }
    Some((base, memory))
}

/// Un ejecutable de dirección fija de `machine`: sus segmentos y entrada.
pub fn executable(file: &[u8], machine: u16) -> Option<Image<'_>> {
    parse_type(file, machine, 2)
}

/// `None` si no es un ELF64 reubicable de `machine`.
pub fn parse(file: &[u8], machine: u16) -> Option<Image<'_>> {
    parse_type(file, machine, 3)
}

fn parse_type(file: &[u8], machine: u16, kind: u16) -> Option<Image<'_>> {
    // ELF64, little endian.
    if !file.starts_with(b"\x7FELF\x02\x01")
        || half(file, 16)? != kind
        || half(file, 18)? != machine
    {
        return None;
    }
    let table = usize::try_from(long(file, 32)?).ok()?;
    let count = usize::from(half(file, 56)?);
    if usize::from(half(file, 54)?) != PHDR_BYTES {
        return None;
    }
    let headers = file.get(table..table.checked_add(count.checked_mul(PHDR_BYTES)?)?)?;
    Some(Image {
        file,
        headers,
        machine,
        entry: long(file, 24)?,
    })
}

impl<'a> Image<'a> {
    fn of_type(&self, wanted: u32) -> impl Iterator<Item = Segment> + '_ {
        let (entries, _) = self.headers.as_chunks::<PHDR_BYTES>();
        entries.iter().filter_map(move |entry| {
            (word(entry, 0)? == wanted).then_some(())?;
            let flags = word(entry, 4)?;
            Some(Segment {
                file_offset: long(entry, 8)?,
                address: long(entry, 16)?,
                file_size: long(entry, 32)?,
                size: long(entry, 40)?,
                write: flags & 2 != 0,
                execute: flags & 1 != 0,
            })
        })
    }

    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        self.of_type(LOAD)
    }

    /// El valor de la nota de ese nombre y tipo.
    pub fn note(&self, name: &[u8], kind: u32) -> Option<&[u8]> {
        const NOTE: u32 = 4;
        self.of_type(NOTE).find_map(|segment| {
            let from = usize::try_from(segment.file_offset).ok()?;
            let length = usize::try_from(segment.file_size).ok()?;
            let data = self.file.get(from..from.checked_add(length)?)?;
            let value = 12 + name.len().next_multiple_of(4);
            (word(data, 0)? as usize == name.len() && word(data, 8)? == kind).then_some(())?;
            (data.get(12..12 + name.len())? == name).then_some(())?;
            data.get(value..value.checked_add(word(data, 4)? as usize)?)
        })
    }

    /// Bytes que ocupa la imagen desde su base.
    pub fn size(&self) -> Option<u64> {
        self.segments().try_fold(0, |end: u64, s| {
            Some(end.max(s.address.checked_add(s.size)?))
        })
    }

    /// Los bytes del archivo que van al principio de `segment`.
    pub fn content(&self, segment: Segment) -> Option<&'a [u8]> {
        let from = usize::try_from(segment.file_offset).ok()?;
        let length = usize::try_from(segment.file_size.min(segment.size)).ok()?;
        self.file.get(from..from.checked_add(length)?)
    }

    /// Copia los segmentos en `memory` (a ceros, de `size` bytes) y la prepara
    /// para ejecutarse en `base`. Devuelve dónde quedaron punteros reubicados.
    pub fn load(&self, memory: &mut [u8], base: u64) -> Option<Vec<u64>> {
        for segment in self.segments() {
            let source = self.content(segment)?;
            let to = usize::try_from(segment.address).ok()?;
            memory
                .get_mut(to..to.checked_add(source.len())?)?
                .copy_from_slice(source);
        }
        self.relocate(memory, base)
    }

    fn relocate(&self, memory: &mut [u8], base: u64) -> Option<Vec<u64>> {
        let mut pointers = Vec::new();
        let Some(dynamic) = self.of_type(DYNAMIC).next() else {
            return Some(pointers);
        };
        let (mut table, mut bytes) = (0, 0);
        for entry in self.content(dynamic)?.as_chunks::<16>().0 {
            match long(entry, 0)? {
                0 => break,
                7 => table = usize::try_from(long(entry, 8)?).ok()?,
                8 => bytes = usize::try_from(long(entry, 8)?).ok()?,
                // Reubicaciones de otras formas: no se admiten.
                17 | 23 => return None,
                _ => {}
            }
        }
        // `R_*_RELATIVE`.
        let relative = if self.machine == AARCH64 { 1027 } else { 3 };
        let count = bytes / 24;
        for index in 0..count {
            let entry: [u8; 24] = *memory
                .get(table.checked_add(index * 24)?..)?
                .first_chunk()?;
            let kind = long(&entry, 8)? as u32;
            if kind == 0 {
                continue;
            }
            if kind != relative || long(&entry, 8)? >> 32 != 0 {
                return None;
            }
            let at = usize::try_from(long(&entry, 0)?).ok()?;
            let value = base.wrapping_add(long(&entry, 16)?);
            memory
                .get_mut(at..at.checked_add(8)?)?
                .copy_from_slice(&value.to_le_bytes());
            pointers.push(at as u64);
        }
        Some(pointers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un segmento con una reubicación en 0x100 y su tabla dinámica.
    fn file(kind: u64) -> Vec<u8> {
        let mut f = vec![0; 0x200];
        f[..6].copy_from_slice(b"\x7FELF\x02\x01");
        let mut put = |at: usize, value: u64, bytes: usize| {
            f[at..at + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        };
        put(16, 3, 2);
        put(18, u64::from(AARCH64), 2);
        put(24, 0x40, 8);
        put(32, 64, 8);
        put(54, PHDR_BYTES as u64, 2);
        put(56, 2, 2);
        for (at, kind, offset, size) in [(64, LOAD, 0, 0x200), (120, DYNAMIC, 0x180, 48)] {
            put(at, u64::from(kind), 4);
            put(at + 4, 6, 4);
            put(at + 8, offset, 8);
            put(at + 16, offset, 8);
            put(at + 32, size, 8);
            put(at + 40, size, 8);
        }
        // Tabla: en 0x1C0, 24 bytes.
        put(0x180, 7, 8);
        put(0x188, 0x1C0, 8);
        put(0x190, 8, 8);
        put(0x198, 24, 8);
        put(0x1C0, 0x100, 8);
        put(0x1C8, kind, 8);
        put(0x1D0, 0x40, 8);
        f
    }

    #[test]
    fn loads_and_relocates() {
        let file = file(1027);
        let image = parse(&file, AARCH64).unwrap();
        assert_eq!((image.entry, image.size()), (0x40, Some(0x200)));
        let mut memory = vec![0; 0x200];
        image.load(&mut memory, 0x1_0000).unwrap();
        assert_eq!(long(&memory, 0x100), Some(0x1_0040));
    }

    #[test]
    fn rejects_other_machines_relocations_and_damage() {
        let good = file(1027);
        assert!(parse(&good, RISCV).is_none());
        let other = file(257);
        let image = parse(&other, AARCH64).unwrap();
        assert_eq!(image.load(&mut vec![0; 0x200], 0), None);
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xFF;
            if let Some(image) = parse(&bad, AARCH64) {
                let _ = image.size();
                let _ = image.load(&mut vec![0; 0x200], 0);
            }
        }
    }
}
