//! Convierte un ELF reubicable en una aplicación UEFI (PE32+). Rust no tiene
//! destino UEFI para RISC-V; para ARM64 se usa lo mismo y no hace falta otro.

use nano_kernel::elf;

const PAGE: usize = 0x1000;
const FILE_ALIGN: usize = 0x200;
const HEADERS: usize = 0x400;

fn put(out: &mut [u8], at: usize, value: u64, bytes: usize) {
    out[at..at + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
}

/// `machine` es la del ELF y `pe_machine` la de la cabecera PE.
pub fn efi(file: &[u8], machine: u16, pe_machine: u16) -> Result<Vec<u8>, String> {
    let bad = || "cargador ELF no válido".to_string();
    let image = elf::parse(file, machine).ok_or_else(bad)?;
    let size = image.size().ok_or_else(bad)? as usize;
    let size = size.next_multiple_of(PAGE);
    let mut memory = vec![0; size];
    // La primera página es de las cabeceras: todo se desplaza una.
    let pointers = image.load(&mut memory, PAGE as u64).ok_or_else(bad)?;

    // Reubicaciones del PE: un bloque por página.
    let mut pointers: Vec<usize> = pointers.iter().map(|&at| at as usize + PAGE).collect();
    pointers.sort_unstable();
    let mut relocations = Vec::new();
    for block in pointers.chunk_by(|a, b| a / PAGE == b / PAGE) {
        let count = block.len().next_multiple_of(2);
        relocations.extend(((block[0] / PAGE * PAGE) as u32).to_le_bytes());
        relocations.extend((8 + 2 * count as u32).to_le_bytes());
        for &at in block {
            relocations.extend((0xA000 | (at % PAGE) as u16).to_le_bytes());
        }
        relocations.resize(relocations.len() + 2 * (count - block.len()), 0);
    }

    // (RVA, contenido, características)
    let mut sections: Vec<(usize, &[u8], u32)> = Vec::new();
    for segment in image.segments() {
        let at = segment.address as usize;
        if !at.is_multiple_of(PAGE) {
            return Err(bad());
        }
        let flags = match (segment.write, segment.execute) {
            (_, true) => 0x6000_0020,
            (true, false) => 0xC000_0040,
            (false, false) => 0x4000_0040,
        };
        let data = memory.get(at..at + segment.size as usize).ok_or_else(bad)?;
        sections.push((at + PAGE, data, flags));
    }
    let relocations_at = size + PAGE;
    sections.push((relocations_at, &relocations, 0x4200_0040));
    let total = relocations_at + relocations.len().next_multiple_of(PAGE);

    let mut out = vec![0; HEADERS];
    out[..2].copy_from_slice(b"MZ");
    put(&mut out, 0x3C, 0x40, 4);
    out[0x40..0x44].copy_from_slice(b"PE\0\0");
    put(&mut out, 0x44, u64::from(pe_machine), 2);
    put(&mut out, 0x46, sections.len() as u64, 2);
    put(&mut out, 0x54, 240, 2);
    put(&mut out, 0x56, 0x222, 2);
    let optional = 0x58;
    put(&mut out, optional, 0x20B, 2);
    put(&mut out, optional + 16, image.entry + PAGE as u64, 4);
    put(&mut out, optional + 32, PAGE as u64, 4);
    put(&mut out, optional + 36, FILE_ALIGN as u64, 4);
    put(&mut out, optional + 56, total as u64, 4);
    put(&mut out, optional + 60, HEADERS as u64, 4);
    // Aplicación UEFI.
    put(&mut out, optional + 68, 10, 2);
    put(&mut out, optional + 108, 16, 4);
    put(&mut out, optional + 152, relocations_at as u64, 4);
    put(&mut out, optional + 156, relocations.len() as u64, 4);
    for (index, &(at, data, flags)) in sections.iter().enumerate() {
        let header = optional + 240 + index * 40;
        // Cada sección llega hasta la siguiente: sin huecos.
        let next = sections.get(index + 1).map_or(total, |s| s.0);
        let raw = data.len().next_multiple_of(FILE_ALIGN);
        let offset = out.len();
        out[header..header + 5].copy_from_slice(b".nano");
        put(&mut out, header + 8, (next - at) as u64, 4);
        put(&mut out, header + 12, at as u64, 4);
        put(&mut out, header + 16, raw as u64, 4);
        put(&mut out, header + 20, offset as u64, 4);
        put(&mut out, header + 36, u64::from(flags), 4);
        out.extend_from_slice(data);
        out.resize(offset + raw, 0);
    }
    Ok(out)
}
