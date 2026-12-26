//! Volumen FAT12 con `EFI/BOOT/BOOTX64.EFI` y archivos en `EFI/NANO`. Lo usan
//! `xtask` para la ISO y el instalador para el disco. Salida determinista.

pub const SECTOR: usize = 512;
/// El tamaño es múltiplo de un sector de CD, como exige El Torito.
const ALIGN: usize = 2048;
/// Clusters 2 a 4: directorios EFI, BOOT y NANO.
pub const FIRST_FILE_CLUSTER: usize = 5;
/// Entradas libres del directorio NANO (16 menos `.` y `..`).
const MAX_FILES: usize = 14;
const DIRECTORY: u8 = 0x10;

/// Nombre 8.3 rellenado con espacios y contenido.
pub type File<'a> = (&'a [u8; 11], &'a [u8]);

fn put(buffer: &mut [u8], offset: usize, bytes: &[u8]) {
    buffer[offset..offset + bytes.len()].copy_from_slice(bytes);
}

fn put16(buffer: &mut [u8], offset: usize, value: u16) {
    put(buffer, offset, &value.to_le_bytes());
}

fn put32(buffer: &mut [u8], offset: usize, value: u32) {
    put(buffer, offset, &value.to_le_bytes());
}

fn clusters_of(file: &[u8]) -> usize {
    file.len().div_ceil(SECTOR).max(1)
}

struct Geometry {
    clusters: usize,
    fat_sectors: usize,
    total: usize,
}

fn geometry(efi: &[u8], files: &[File]) -> Option<Geometry> {
    let data: usize = files.iter().map(|f| clusters_of(f.1)).sum();
    let clusters = FIRST_FILE_CLUSTER - 2 + clusters_of(efi) + data;
    if clusters >= 4085 || files.len() > MAX_FILES {
        return None;
    }
    let fat_sectors = ((clusters + 2) * 3).div_ceil(2).div_ceil(SECTOR);
    Some(Geometry {
        clusters,
        fat_sectors,
        total: 1 + 2 * fat_sectors + 1 + clusters,
    })
}

/// Bytes que ocupa el volumen, o `None` si no cabe en FAT12.
pub fn volume_bytes(efi: &[u8], files: &[File]) -> Option<usize> {
    Some((geometry(efi, files)?.total * SECTOR).next_multiple_of(ALIGN))
}

/// Entradas de nombre largo en `offset`, de la última parte a la primera.
/// Devuelve cuánto ocupan.
fn long_name(image: &mut [u8], offset: usize, long: &str, short: &[u8; 11]) -> Option<usize> {
    const PLACES: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    if !long.is_ascii() || long.is_empty() || long.len() > 2 * PLACES.len() {
        return None;
    }
    let sum = short
        .iter()
        .fold(0_u8, |sum, &b| sum.rotate_right(1).wrapping_add(b));
    let parts = long.len().div_ceil(PLACES.len());
    for part in 0..parts {
        let number = parts - part;
        let entry = image.get_mut(offset + 32 * part..)?.get_mut(..32)?;
        entry.fill(0);
        entry[0] = number as u8 | if part == 0 { 0x40 } else { 0 };
        entry[11] = 0x0F;
        entry[13] = sum;
        for (index, &place) in PLACES.iter().enumerate() {
            let at = (number - 1) * PLACES.len() + index;
            let value = match long.as_bytes().get(at) {
                Some(&letter) => u16::from(letter),
                None if at == long.len() => 0,
                None => 0xFFFF,
            };
            entry[place..place + 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    Some(32 * parts)
}

fn set_fat(image: &mut [u8], fat_sectors: usize, cluster: usize, value: u16) {
    for copy in 0..2 {
        let offset = (1 + copy * fat_sectors) * SECTOR + cluster * 3 / 2;
        if cluster.is_multiple_of(2) {
            image[offset] = value as u8;
            image[offset + 1] |= (value >> 8) as u8;
        } else {
            image[offset] |= (value << 4) as u8;
            image[offset + 1] = (value >> 4) as u8;
        }
    }
}

fn entry(
    image: &mut [u8],
    offset: usize,
    name: &[u8; 11],
    attributes: u8,
    cluster: usize,
    size: usize,
) {
    put(image, offset, name);
    image[offset + 11] = attributes;
    put16(image, offset + 26, cluster as u16);
    put32(image, offset + 28, size as u32);
}

/// Escribe el volumen en `image`, que debe medir [`volume_bytes`].
pub fn write_volume(image: &mut [u8], efi: &[u8], files: &[File]) -> Option<()> {
    write_volume_as(image, b"BOOTX64 EFI", None, efi, files)
}

/// Como `write_volume`, con el nombre de arranque de otra arquitectura; `long`
/// es su nombre largo (hasta 26 signos ASCII) si no cabe en 8+3.
pub fn write_volume_as(
    image: &mut [u8],
    name: &[u8; 11],
    long: Option<&str>,
    efi: &[u8],
    files: &[File],
) -> Option<()> {
    let g = geometry(efi, files)?;
    if Some(image.len()) != volume_bytes(efi, files) {
        return None;
    }
    image.fill(0);
    let root_sector = 1 + 2 * g.fat_sectors;
    let data_sector = root_sector + 1;

    put(image, 0, &[0xEB, 0x3C, 0x90]);
    put(image, 3, b"NANOOS  ");
    put16(image, 11, SECTOR as u16);
    image[13] = 1; // sectores por cluster
    put16(image, 14, 1); // reservados
    image[16] = 2; // copias de la FAT
    put16(image, 17, 16); // entradas en el directorio raíz
    put16(image, 19, g.total as u16);
    image[21] = 0xF8;
    put16(image, 22, g.fat_sectors as u16);
    put16(image, 24, 32);
    put16(image, 26, 64);
    image[36] = 0x80;
    image[38] = 0x29;
    put32(image, 39, 0x4E41_4E4F);
    put(image, 43, b"NANOOS ESP FAT12   ");
    put(image, 510, &[0x55, 0xAA]);

    for (cluster, value) in [(0, 0xFF8), (1, 0xFFF), (2, 0xFFF), (3, 0xFFF), (4, 0xFFF)] {
        set_fat(image, g.fat_sectors, cluster, value);
    }

    let at = |cluster: usize| (data_sector + cluster - 2) * SECTOR;
    entry(image, root_sector * SECTOR, b"EFI        ", DIRECTORY, 2, 0);
    for (directory, parent) in [(2, 0), (3, 2), (4, 2)] {
        entry(
            image,
            at(directory),
            b".          ",
            DIRECTORY,
            directory,
            0,
        );
        entry(
            image,
            at(directory) + 32,
            b"..         ",
            DIRECTORY,
            parent,
            0,
        );
    }
    entry(image, at(2) + 64, b"BOOT       ", DIRECTORY, 3, 0);
    entry(image, at(2) + 96, b"NANO       ", DIRECTORY, 4, 0);

    let mut cluster = FIRST_FILE_CLUSTER;
    let boot = [(3, name, efi)];
    let nano = files.iter().map(|f| (4, f.0, f.1));
    for (index, (directory, name, data)) in boot.into_iter().chain(nano).enumerate() {
        // BOOTX64 es la primera entrada de BOOT; el resto siguen en NANO.
        let slot = if directory == 3 { 0 } else { index - 1 };
        let mut offset = at(directory) + 64 + 32 * slot;
        // El nombre largo precede a la entrada corta del ejecutable.
        if let Some(long) = long.filter(|_| directory == 3) {
            offset += long_name(image, offset, long, name)?;
        }
        entry(image, offset, name, 0x20, cluster, data.len());
        put(image, at(cluster), data);
        let last = cluster + clusters_of(data) - 1;
        for link in cluster..last {
            set_fat(image, g.fat_sectors, link, link as u16 + 1);
        }
        set_fat(image, g.fat_sectors, last, 0xFFF);
        cluster = last + 1;
    }
    debug_assert_eq!(cluster, g.clusters + 2);
    Some(())
}

fn le(data: &[u8], at: usize, bytes: usize) -> Option<usize> {
    let field = data.get(at..at + bytes)?;
    Some(
        field
            .iter()
            .rev()
            .fold(0, |n, &b| (n << 8) | usize::from(b)),
    )
}

/// Contenido de `EFI/BOOT/name` o `EFI/NANO/name` en un volumen escrito por
/// [`write_volume`]. Sus archivos son contiguos.
pub fn read<'a>(volume: &'a [u8], name: &[u8; 11]) -> Option<&'a [u8]> {
    let fat_sectors = le(volume, 22, 2)?;
    let data = 1 + 2 * fat_sectors + 1;
    // BOOT y NANO ocupan los clusters 3 y 4.
    [3, 4].into_iter().find_map(|directory| {
        let start = (data + directory - 2) * SECTOR;
        let entries = volume.get(start..start + SECTOR)?;
        let entry = entries.chunks(32).find(|e| e.starts_with(name))?;
        let (cluster, size) = (le(entry, 26, 2)?, le(entry, 28, 4)?);
        let at = (data + cluster.checked_sub(2)?) * SECTOR;
        volume.get(at..at.checked_add(size)?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le16(data: &[u8], at: usize) -> usize {
        usize::from(u16::from_le_bytes([data[at], data[at + 1]]))
    }

    /// Recorre la cadena FAT12 y devuelve el contenido del archivo.
    fn read_file(image: &[u8], entry: usize) -> Vec<u8> {
        let data = (1 + 2 * le16(image, 22) + 1) * SECTOR;
        let (mut cluster, size) = (le16(image, entry + 26), le16(image, entry + 28));
        let size = size | (le16(image, entry + 30) << 16);
        let mut out = Vec::new();
        while cluster < 0xFF8 {
            let start = data + (cluster - 2) * SECTOR;
            out.extend_from_slice(&image[start..start + SECTOR]);
            let pair = le16(image, SECTOR + cluster * 3 / 2);
            cluster = if cluster.is_multiple_of(2) {
                pair & 0xFFF
            } else {
                pair >> 4
            };
        }
        out.truncate(size);
        out
    }

    fn volume(efi: &[u8], files: &[File]) -> Vec<u8> {
        let mut image = vec![0; volume_bytes(efi, files).unwrap()];
        write_volume(&mut image, efi, files).unwrap();
        image
    }

    #[test]
    fn files_can_be_read_back() {
        for size in [1, SECTOR, SECTOR + 1, 200_000] {
            let efi: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let files: [File; 2] = [(b"INITRD     ", b"uno"), (b"PACKAGES   ", &efi)];
            let image = volume(&efi, &files);
            assert_eq!(image.len() % ALIGN, 0);
            let data = (1 + 2 * le16(&image, 22) + 1) * SECTOR;
            let (boot, nano) = (data + SECTOR, data + 2 * SECTOR);
            assert_eq!(read_file(&image, boot + 64), efi, "tamaño {size}");
            assert_eq!(read_file(&image, nano + 64), b"uno");
            assert_eq!(read_file(&image, nano + 96), efi);
            assert_eq!(read(&image, b"BOOTX64 EFI"), Some(&efi[..]));
            assert_eq!(read(&image, b"INITRD     "), Some(&b"uno"[..]));
            assert_eq!(read(&image, b"PACKAGES   "), Some(&efi[..]));
            assert_eq!(read(&image, b"NO         "), None);
            assert_eq!(read(&image[..SECTOR], b"INITRD     "), None);
        }
    }

    #[test]
    fn rejects_what_does_not_fit() {
        assert!(volume_bytes(&vec![0; 4085 * SECTOR], &[]).is_none());
        let many: [File; 15] = [(b"X          ", b""); 15];
        assert!(volume_bytes(b"", &many).is_none());
        assert!(write_volume(&mut [0; 16], b"", &[]).is_none());
    }
}
