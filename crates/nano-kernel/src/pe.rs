//! Lo mínimo del formato PE: cabeceras y secciones. Sirve para la imagen del
//! propio kernel (ya en memoria) y para los programas del initrd (archivo).

#[derive(Clone, Copy, Debug)]
pub struct Section {
    /// Posición respecto a la base de la imagen.
    pub address: u64,
    /// Bytes que ocupa en memoria.
    pub size: u64,
    pub file_offset: u64,
    pub file_size: u64,
    pub write: bool,
    pub execute: bool,
}

pub struct Image<'a> {
    pub base: u64,
    /// Punto de entrada respecto a `base`.
    pub entry: u64,
    headers: &'a [u8],
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn half(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

/// `None` si no es un PE de 64 bits bien formado.
pub fn parse(image: &[u8]) -> Option<Image<'_>> {
    let pe = word(image, 0x3C)? as usize;
    let optional = pe.checked_add(24)?;
    if !image.starts_with(b"MZ")
        || word(image, pe)? != 0x0000_4550
        || half(image, optional)? != 0x20B
    {
        return None;
    }
    let count = half(image, pe + 6)? as usize;
    let table = optional + half(image, pe + 20)? as usize;
    let base =
        u64::from(word(image, optional + 24)?) | (u64::from(word(image, optional + 28)?) << 32);
    Some(Image {
        base,
        entry: u64::from(word(image, optional + 16)?),
        headers: image.get(table..table + 40 * count)?,
    })
}

impl Image<'_> {
    pub fn sections(&self) -> impl Iterator<Item = Section> {
        self.headers.as_chunks::<40>().0.iter().map(|header| {
            let field = |at: usize| word(header, at).unwrap_or(0);
            Section {
                size: u64::from(field(8)),
                address: u64::from(field(12)),
                file_size: u64::from(field(16)),
                file_offset: u64::from(field(20)),
                write: field(36) & 0x8000_0000 != 0,
                execute: field(36) & 0x2000_0000 != 0,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut data = vec![0; 512];
        let put = |data: &mut Vec<u8>, at: usize, value: u32| {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        data[..2].copy_from_slice(b"MZ");
        put(&mut data, 0x3C, 0x40);
        put(&mut data, 0x40, 0x4550);
        put(&mut data, 0x46, 1); // una sección
        data[0x54] = 0x70; // cabecera opcional de 0x70 bytes
        put(&mut data, 0x58, 0x20B);
        put(&mut data, 0x58 + 16, 0x1000);
        put(&mut data, 0x58 + 28, 0x4000);
        let section = 0x58 + 0x70;
        put(&mut data, section + 8, 0x20);
        put(&mut data, section + 12, 0x1000);
        put(&mut data, section + 36, 0x2000_0000);
        data
    }

    #[test]
    fn reads_headers_and_sections() {
        let data = sample();
        let image = parse(&data).unwrap();
        assert_eq!((image.base, image.entry), (0x4000_0000_0000, 0x1000));
        let section = image.sections().next().unwrap();
        assert_eq!((section.address, section.size), (0x1000, 0x20));
        assert!(section.execute && !section.write);
    }

    #[test]
    fn rejects_truncated_or_foreign_files() {
        assert!(parse(b"MZ").is_none());
        assert!(parse(&sample()[..0x60]).is_none());
        let mut elf = sample();
        elf[0] = 0x7F;
        assert!(parse(&elf).is_none());
    }
}
