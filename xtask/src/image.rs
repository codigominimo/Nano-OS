//! Genera la ISO: ISO 9660 + El Torito (plataforma EFI) cuya imagen de arranque
//! es el volumen FAT12 de `nano_kernel::fat`. También es híbrida: grabada tal cual
//! en una memoria USB, un MBR señala esa misma imagen. Salida determinista.

const CD_SECTOR: usize = 2048;

// Distribución fija de la ISO, en sectores de 2048 bytes.
const PVD: usize = 16;
const BOOT_RECORD: usize = 17;
const TERMINATOR: usize = 18;
const CATALOG: usize = 19;
const PATH_TABLE_LE: usize = 20;
const PATH_TABLE_BE: usize = 21;
const ROOT_DIR: usize = 22;
const BOOT_IMAGE: usize = 23;

use nano_kernel::fat::{self, SECTOR};

fn put(buffer: &mut [u8], offset: usize, bytes: &[u8]) {
    buffer[offset..offset + bytes.len()].copy_from_slice(bytes);
}

fn put16(buffer: &mut [u8], offset: usize, value: u16) {
    put(buffer, offset, &value.to_le_bytes());
}

fn put32(buffer: &mut [u8], offset: usize, value: u32) {
    put(buffer, offset, &value.to_le_bytes());
}

/// Volumen FAT12 con el ejecutable EFI y los archivos de `EFI/NANO`.
pub fn esp(efi: &[u8], files: &[fat::File]) -> Result<Vec<u8>, String> {
    let too_big = || format!("{} bytes de kernel no caben en FAT12", efi.len());
    let mut volume = vec![0; fat::volume_bytes(efi, files).ok_or_else(too_big)?];
    fat::write_volume(&mut volume, efi, files).ok_or_else(too_big)?;
    Ok(volume)
}
/// Empaqueta los archivos en el formato de `nano_kernel::initrd`.
pub fn initrd(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    const NAME: usize = 16;
    let mut out = b"NANOIRD1".to_vec();
    out.extend((files.len() as u32).to_le_bytes());
    let mut offset = out.len() + files.len() * (NAME + 8);
    for (name, data) in files {
        let mut field = [0; NAME];
        field[..name.len()].copy_from_slice(name.as_bytes());
        out.extend(field);
        out.extend((offset as u32).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in files {
        out.extend(data);
    }
    out
}

/// Entero en ambos órdenes de bytes, como exige ISO 9660.
fn both32(buffer: &mut [u8], offset: usize, value: u32) {
    put32(buffer, offset, value);
    put(buffer, offset + 4, &value.to_be_bytes());
}

fn both16(buffer: &mut [u8], offset: usize, value: u16) {
    put16(buffer, offset, value);
    put(buffer, offset + 2, &value.to_be_bytes());
}

fn directory_record(name: &[u8], lba: usize, size: usize, directory: bool) -> Vec<u8> {
    let length = (33 + name.len()).next_multiple_of(2);
    let mut record = vec![0; length];
    record[0] = length as u8;
    both32(&mut record, 2, lba as u32);
    both32(&mut record, 10, size as u32);
    put(&mut record, 18, &[70, 1, 1, 0, 0, 0, 0]); // fecha fija
    record[25] = if directory { 2 } else { 0 };
    both16(&mut record, 28, 1);
    record[32] = name.len() as u8;
    put(&mut record, 33, name);
    record
}

pub fn iso(boot_image: &[u8]) -> Vec<u8> {
    let sectors = BOOT_IMAGE + boot_image.len().div_ceil(CD_SECTOR);
    let mut iso = vec![0; sectors * CD_SECTOR];
    let at = |sector: usize| sector * CD_SECTOR;

    for (sector, kind) in [(PVD, 1), (BOOT_RECORD, 0), (TERMINATOR, 255)] {
        iso[at(sector)] = kind;
        put(&mut iso, at(sector) + 1, b"CD001\x01");
    }

    let pvd = &mut iso[at(PVD)..at(PVD + 1)];
    pvd[8..72].fill(b' ');
    put(pvd, 40, b"NANOOS");
    both32(pvd, 80, sectors as u32);
    both16(pvd, 120, 1);
    both16(pvd, 124, 1);
    both16(pvd, 128, CD_SECTOR as u16);
    both32(pvd, 132, 10); // tamaño de la tabla de rutas
    put32(pvd, 140, PATH_TABLE_LE as u32);
    put(pvd, 148, &(PATH_TABLE_BE as u32).to_be_bytes());
    let root = directory_record(&[0], ROOT_DIR, CD_SECTOR, true);
    put(pvd, 156, &root);
    pvd[190..813].fill(b' ');
    for date in [813, 830, 847, 864] {
        pvd[date..date + 16].fill(b'0');
    }
    pvd[881] = 1;

    put(&mut iso, at(BOOT_RECORD) + 7, b"EL TORITO SPECIFICATION");
    put32(&mut iso, at(BOOT_RECORD) + 71, CATALOG as u32);

    let catalog = &mut iso[at(CATALOG)..at(CATALOG + 1)];
    catalog[0] = 1; // entrada de validación
    catalog[1] = 0xEF; // plataforma EFI
    put(catalog, 30, &[0x55, 0xAA]);
    let sum = catalog[..32]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&word| u16::from_le_bytes(word))
        .fold(0u16, u16::wrapping_add);
    put16(catalog, 28, sum.wrapping_neg());
    catalog[32] = 0x88; // arrancable, sin emulación
    put16(catalog, 38, (boot_image.len() / SECTOR) as u16);
    put32(catalog, 40, BOOT_IMAGE as u32);

    iso[at(PATH_TABLE_LE)] = 1;
    put32(&mut iso, at(PATH_TABLE_LE) + 2, ROOT_DIR as u32);
    put16(&mut iso, at(PATH_TABLE_LE) + 6, 1);
    iso[at(PATH_TABLE_BE)] = 1;
    put(
        &mut iso,
        at(PATH_TABLE_BE) + 2,
        &(ROOT_DIR as u32).to_be_bytes(),
    );
    put(&mut iso, at(PATH_TABLE_BE) + 6, &1u16.to_be_bytes());

    let mut offset = at(ROOT_DIR);
    for record in [
        directory_record(&[0], ROOT_DIR, CD_SECTOR, true),
        directory_record(&[1], ROOT_DIR, CD_SECTOR, true),
        directory_record(b"EFIBOOT.IMG;1", BOOT_IMAGE, boot_image.len(), false),
    ] {
        put(&mut iso, offset, &record);
        offset += record.len();
    }

    put(&mut iso, at(BOOT_IMAGE), boot_image);
    mbr(&mut iso, at(BOOT_IMAGE) / SECTOR, boot_image.len() / SECTOR);
    iso
}

/// En los primeros 512 bytes, que ISO 9660 deja libres: una partición de
/// sistema EFI, que es lo que busca el firmware en un USB.
fn mbr(image: &mut [u8], start: usize, sectors: usize) {
    const ENTRY: usize = 446;
    // Dirección por cilindros sin uso: manda la lineal.
    put(image, ENTRY + 1, &[0xFE, 0xFF, 0xFF]);
    image[ENTRY + 4] = 0xEF;
    put(image, ENTRY + 5, &[0xFE, 0xFF, 0xFF]);
    put32(image, ENTRY + 8, start as u32);
    put32(image, ENTRY + 12, sectors as u32);
    put(image, 510, &[0x55, 0xAA]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le16(data: &[u8], at: usize) -> usize {
        usize::from(u16::from_le_bytes([data[at], data[at + 1]]))
    }

    #[test]
    fn initrd_is_readable_by_the_kernel() {
        let image = initrd(&[("uno", vec![1, 2]), ("dos", vec![3])]);
        let files: Vec<_> = nano_kernel::initrd::parse(&image)
            .unwrap()
            .map(|f| (f.name, f.data))
            .collect();
        assert_eq!(files, [("uno", &[1, 2][..]), ("dos", &[3][..])]);
    }

    #[test]
    fn a_usb_stick_finds_the_boot_partition() {
        let boot = esp(b"MZ", &[]).unwrap();
        let image = iso(&boot);
        assert_eq!((image[450], &image[510..512]), (0xEF, &[0x55, 0xAA][..]));
        let start = le16(&image, 454) * SECTOR;
        assert_eq!(le16(&image, 458) * SECTOR, boot.len());
        assert_eq!(&image[start..][..boot.len()], boot);
    }

    #[test]
    fn el_torito_catalog_is_valid() {
        let boot = esp(b"MZ", &[]).unwrap();
        let image = iso(&boot);
        let catalog = &image[CATALOG * CD_SECTOR..];
        let sum = (0..16).fold(0usize, |sum, i| (sum + le16(catalog, i * 2)) & 0xFFFF);
        assert_eq!(sum, 0);
        assert_eq!((catalog[1], catalog[32]), (0xEF, 0x88));
        assert_eq!(le16(catalog, 38), boot.len() / SECTOR);
        assert_eq!(&image[BOOT_IMAGE * CD_SECTOR..][..boot.len()], boot);
        assert_eq!(iso(&boot), image, "la salida debe ser determinista");
    }
}
