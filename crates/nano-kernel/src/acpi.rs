//! Lectura de tablas ACPI: solo lo que necesita el inventario. No confía en el
//! firmware: cada acceso se comprueba y cada tabla valida su suma.

const HEADER: usize = 36;
/// Ninguna tabla de las que se leen se acerca a este tamaño.
const MAX_LENGTH: usize = 1 << 20;

#[derive(Debug, PartialEq, Eq)]
pub enum AcpiError {
    /// La dirección no es legible.
    Unmapped,
    Signature,
    Length,
    Checksum,
}

#[derive(Clone, Copy)]
pub struct Table<'a> {
    pub signature: [u8; 4],
    /// La tabla completa, cabecera incluida.
    pub data: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub revision: u8,
    pub tables: usize,
    /// Tablas referenciadas que no superaron la validación.
    pub rejected: usize,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn sums_to_zero(data: &[u8]) -> bool {
    data.iter().fold(0_u8, |sum, b| sum.wrapping_add(*b)) == 0
}

fn table<'a>(
    address: u64,
    read: &impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Result<Table<'a>, AcpiError> {
    let header = read(address, HEADER).ok_or(AcpiError::Unmapped)?;
    let length = u32_at(header, 4).ok_or(AcpiError::Length)? as usize;
    if !(HEADER..=MAX_LENGTH).contains(&length) {
        return Err(AcpiError::Length);
    }
    let data = read(address, length).ok_or(AcpiError::Unmapped)?;
    if !sums_to_zero(data) {
        return Err(AcpiError::Checksum);
    }
    let signature = *data.first_chunk().ok_or(AcpiError::Length)?;
    Ok(Table { signature, data })
}

/// Recorre las tablas a partir del RSDP. `read` devuelve memoria física.
pub fn walk<'a>(
    rsdp: u64,
    read: impl Fn(u64, usize) -> Option<&'a [u8]>,
    mut visit: impl FnMut(Table<'a>),
) -> Result<Summary, AcpiError> {
    let root = read(rsdp, 20).ok_or(AcpiError::Unmapped)?;
    if !root.starts_with(b"RSD PTR ") {
        return Err(AcpiError::Signature);
    }
    if !sums_to_zero(root) {
        return Err(AcpiError::Checksum);
    }
    let revision = root[15];
    // Desde ACPI 2.0 el RSDP se alarga y apunta a la XSDT, de 64 bits.
    let (address, width, signature) = if revision >= 2 {
        let extended = read(rsdp, 36).ok_or(AcpiError::Unmapped)?;
        if !sums_to_zero(extended) {
            return Err(AcpiError::Checksum);
        }
        (u64_at(extended, 24), 8, b"XSDT")
    } else {
        (u32_at(root, 16).map(u64::from), 4, b"RSDT")
    };
    let index = table(address.ok_or(AcpiError::Length)?, &read)?;
    if &index.signature != signature {
        return Err(AcpiError::Signature);
    }

    let mut summary = Summary {
        revision,
        tables: 0,
        rejected: 0,
    };
    for entry in index.data[HEADER..].chunks_exact(width) {
        let mut bytes = [0; 8];
        bytes[..width].copy_from_slice(entry);
        match table(u64::from_le_bytes(bytes), &read) {
            Ok(found) => {
                summary.tables += 1;
                visit(found);
            }
            Err(_) => summary.rejected += 1,
        }
    }
    Ok(summary)
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Processors {
    pub cpus: usize,
    pub io_apics: usize,
}

/// Procesadores y controladores de interrupciones descritos en la MADT (`APIC`).
pub fn madt(data: &[u8]) -> Processors {
    let mut found = Processors::default();
    let mut rest = data.get(44..).unwrap_or_default();
    while let [kind, length, ..] = *rest {
        let Some(entry) = rest.get(..length as usize).filter(|e| e.len() >= 2) else {
            break;
        };
        // Bit 0 de las banderas: procesador habilitado.
        let enabled = |at: usize| u32_at(entry, at).is_some_and(|flags| flags & 1 != 0);
        match kind {
            0 if enabled(4) => found.cpus += 1,
            1 => found.io_apics += 1,
            9 if enabled(8) => found.cpus += 1,
            _ => {}
        }
        rest = &rest[entry.len()..];
    }
    found
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ecam {
    pub base: u64,
    pub first_bus: u8,
    pub last_bus: u8,
}

/// Ventanas de configuración PCIe de la MCFG.
pub fn mcfg(data: &[u8]) -> impl Iterator<Item = Ecam> + '_ {
    data.get(44..)
        .unwrap_or_default()
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| Ecam {
            base: u64_at(entry, 0).unwrap_or(0),
            first_bus: entry[10],
            last_bus: entry[11],
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix_sum(data: &mut [u8], at: usize) {
        data[at] = 0;
        let sum = data.iter().fold(0_u8, |s, b| s.wrapping_add(*b));
        data[at] = 0_u8.wrapping_sub(sum);
    }

    fn sdt(signature: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut data = vec![0; HEADER];
        data[..4].copy_from_slice(signature);
        data[4..8].copy_from_slice(&((HEADER + body.len()) as u32).to_le_bytes());
        data.extend_from_slice(body);
        fix_sum(&mut data, 9);
        data
    }

    /// "Memoria" con un bloque cada 0x1000: RSDP, XSDT y las tablas dadas.
    fn memory(children: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut rsdp = vec![0; 36];
        rsdp[..8].copy_from_slice(b"RSD PTR ");
        rsdp[15] = 2;
        rsdp[20..24].copy_from_slice(&36_u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x2000_u64.to_le_bytes());
        fix_sum(&mut rsdp[..20], 8);
        fix_sum(&mut rsdp, 32);
        let pointers: Vec<u8> = (0..children.len() as u64)
            .flat_map(|i| (0x3000 + i * 0x1000).to_le_bytes())
            .collect();
        let mut blocks = vec![rsdp, sdt(b"XSDT", &pointers)];
        blocks.extend_from_slice(children);
        blocks
    }

    fn walk_blocks(blocks: &[Vec<u8>]) -> (Result<Summary, AcpiError>, Vec<[u8; 4]>) {
        let mut seen = Vec::new();
        let read = |address: u64, length: usize| {
            let block = blocks.get((address / 0x1000).checked_sub(1)? as usize)?;
            block.get(..length)
        };
        let result = walk(0x1000, read, |t| seen.push(t.signature));
        (result, seen)
    }

    #[test]
    fn visits_valid_tables_and_counts_bad_ones() {
        let mut broken = sdt(b"HPET", &[1, 2, 3]);
        broken[HEADER] ^= 1;
        let blocks = memory(&[sdt(b"APIC", &[0; 8]), broken]);
        let (summary, seen) = walk_blocks(&blocks);
        assert_eq!(
            summary,
            Ok(Summary {
                revision: 2,
                tables: 1,
                rejected: 1
            })
        );
        assert_eq!(seen, [*b"APIC"]);
    }

    #[test]
    fn rejects_corrupt_root_and_unreadable_memory() {
        let mut blocks = memory(&[]);
        blocks[0][9] ^= 1;
        assert_eq!(walk_blocks(&blocks).0, Err(AcpiError::Checksum));
        blocks[0][0] = b'x';
        assert_eq!(walk_blocks(&blocks).0, Err(AcpiError::Signature));
        assert_eq!(walk_blocks(&[]).0, Err(AcpiError::Unmapped));
    }

    #[test]
    fn counts_enabled_processors() {
        let mut body = vec![0; 8];
        body.extend([0, 8, 0, 0, 1, 0, 0, 0]); // CPU habilitada
        body.extend([0, 8, 1, 1, 0, 0, 0, 0]); // deshabilitada
        body.extend([1, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // IOAPIC
        body.extend([2, 0]); // longitud inválida: se detiene
        let found = madt(&sdt(b"APIC", &body));
        assert_eq!(
            found,
            Processors {
                cpus: 1,
                io_apics: 1
            }
        );
    }

    #[test]
    fn reads_ecam_windows() {
        let mut body = vec![0; 8];
        body.extend(0xE000_0000_u64.to_le_bytes());
        body.extend([0, 0, 0, 255, 0, 0, 0, 0]);
        let windows: Vec<Ecam> = mcfg(&sdt(b"MCFG", &body)).collect();
        assert_eq!(
            windows,
            [Ecam {
                base: 0xE000_0000,
                first_bus: 0,
                last_bus: 255
            }]
        );
    }
}
