//! Formato del initrd: `NANOIRD1`, número de entradas (u32) y, por entrada,
//! nombre (16 bytes, relleno con ceros), desplazamiento y longitud (u32).

pub const MAGIC: &[u8; 8] = b"NANOIRD1";
pub const NAME_BYTES: usize = 16;
pub const ENTRY_BYTES: usize = NAME_BYTES + 8;
pub const HEADER_BYTES: usize = 12;
/// Límite para no agotar la memoria con un initrd defectuoso.
pub const MAX_FILES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?) as usize)
}

fn file(image: &[u8], index: usize) -> Option<File<'_>> {
    let entry = image.get(HEADER_BYTES + index * ENTRY_BYTES..)?;
    let entry = entry.get(..ENTRY_BYTES)?;
    let name = entry[..NAME_BYTES].split(|&b| b == 0).next()?;
    let plain = |b: &u8| b.is_ascii_alphanumeric() || *b == b'-';
    if name.is_empty() || !name.iter().all(plain) {
        return None;
    }
    let start = u32_at(entry, NAME_BYTES)?;
    let length = u32_at(entry, NAME_BYTES + 4)?;
    Some(File {
        name: core::str::from_utf8(name).ok()?,
        data: image.get(start..start.checked_add(length)?)?,
    })
}

/// `None` si la cabecera o alguna entrada no son válidas.
pub fn parse(image: &[u8]) -> Option<impl Iterator<Item = File<'_>>> {
    let count = u32_at(image, 8)?;
    if !image.starts_with(MAGIC)
        || count > MAX_FILES
        || !(0..count).all(|i| file(image, i).is_some())
    {
        return None;
    }
    Some((0..count).filter_map(|i| file(image, i)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(name: &[u8], start: u32, length: u32) -> Vec<u8> {
        let mut image = MAGIC.to_vec();
        image.extend(1_u32.to_le_bytes());
        let mut field = [0; NAME_BYTES];
        field[..name.len()].copy_from_slice(name);
        image.extend(field);
        image.extend(start.to_le_bytes());
        image.extend(length.to_le_bytes());
        image.extend(b"hola");
        image
    }

    #[test]
    fn reads_entries() {
        let image = image(b"echo", 36, 4);
        let files: Vec<File> = parse(&image).unwrap().collect();
        assert_eq!(
            files,
            [File {
                name: "echo",
                data: b"hola"
            }]
        );
    }

    #[test]
    fn rejects_damage() {
        assert!(parse(b"NANOIRD1").is_none());
        assert!(parse(&image(b"echo", 36, 5)).is_none());
        assert!(parse(&image(b"echo", u32::MAX, 4)).is_none());
        assert!(parse(&image(b"a\nb", 36, 4)).is_none());
        assert!(parse(&image(b"", 36, 4)).is_none());
        let mut magic = image(b"echo", 36, 4);
        magic[0] = b'x';
        assert!(parse(&magic).is_none());
        let mut many = image(b"echo", 36, 4);
        many[8] = 2;
        assert!(parse(&many).is_none());
    }
}
