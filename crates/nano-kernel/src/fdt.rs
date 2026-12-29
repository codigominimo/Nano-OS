//! Árbol de dispositivos (FDT): la RAM, lo reservado y la frecuencia del
//! temporizador. La entrada no es de fiar: todo acceso se comprueba.

use crate::matrix::{self, Keypad};
use crate::memory::{MemoryRegion, PAGE_SIZE, RegionKind};

const MAGIC: u32 = 0xD00D_FEED;
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;
const MAX_RANGES: usize = 16;

/// Tramos `[inicio, fin)`.
#[derive(Default, Debug)]
pub struct Ranges {
    items: [(u64, u64); MAX_RANGES],
    count: usize,
}

impl Ranges {
    pub fn as_slice(&self) -> &[(u64, u64)] {
        &self.items[..self.count]
    }

    /// `false` si no cabe.
    pub fn push(&mut self, start: u64, end: u64) -> bool {
        let Some(slot) = self.items.get_mut(self.count) else {
            return false;
        };
        *slot = (start, end);
        self.count += 1;
        true
    }
}

#[derive(Debug)]
pub struct Machine {
    pub ram: Ranges,
    pub reserved: Ranges,
    /// Hz del contador de tiempo (RISC-V); 0 si no se indica.
    pub timebase: u64,
    /// RISC-V con AIA: hay IMSIC y APLIC en lugar del PLIC.
    pub aia: bool,
    /// Registros de la IOMMU: SMMUv3 en ARM64, la de RISC-V en RISC-V.
    pub iommu: Option<u64>,
    /// Puente PCIe genérico (ECAM), si lo hay.
    pub pci: Option<PciHost>,
    /// Argumentos de arranque (`/chosen/bootargs`), recortados si no caben.
    pub bootargs: [u8; 128],
    /// Dirección y longitud del volumen de arranque que dejó el cargador.
    pub boot_volume: Option<(u64, u64)>,
    /// Primer GPIO PL061.
    pub gpio: Option<u64>,
    /// Teclado de matriz, sobre ese GPIO.
    pub keypad: Option<Keypad>,
}

impl Machine {
    /// El valor de `clave=valor` entre los argumentos de arranque.
    pub fn argument(&self, key: &str) -> Option<&str> {
        let length = self.bootargs.iter().position(|&b| b == 0)?;
        let text = core::str::from_utf8(&self.bootargs[..length]).ok()?;
        text.split_whitespace()
            .find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciHost {
    /// Base del espacio de configuración del bus 0.
    pub ecam: u64,
    /// Ventana `[inicio, fin)` para BAR de memoria de 32 bits.
    pub window: (u64, u64),
}

/// Propiedades del nodo que se está leyendo, por si es el puente PCIe.
#[derive(Default)]
struct Node<'a> {
    pci: bool,
    reg: &'a [u8],
    ranges: &'a [u8],
    gpio: bool,
    matrix: bool,
    rows: &'a [u8],
    columns: &'a [u8],
    keymap: &'a [u8],
    active_low: bool,
    iommu: bool,
}

impl Node<'_> {
    /// Supone padres de dos celdas, como en las máquinas `virt`.
    fn host(&self) -> Option<PciHost> {
        if !self.pci {
            return None;
        }
        let ecam = be64(self.reg, 0)?;
        // Hijo (3 celdas), padre (2) y longitud (2).
        let window = self.ranges.as_chunks::<28>().0.iter().find_map(|entry| {
            (be32(entry, 0)? >> 24 == 2).then_some(())?;
            let start = be64(entry, 12)?;
            Some((start, start.checked_add(be64(entry, 20)?)?))
        })?;
        Some(PciHost { ecam, window })
    }
}

impl Node<'_> {
    /// Las líneas de `row-gpios` o `col-gpios`: controlador, línea y opciones.
    fn lines(data: &[u8]) -> Option<([u8; matrix::LINES], u8)> {
        let entries = data.as_chunks::<12>().0;
        let mut out = [0; matrix::LINES];
        if entries.is_empty() || entries.len() > out.len() {
            return None;
        }
        for (line, entry) in out.iter_mut().zip(entries) {
            *line = u8::try_from(be32(entry, 4)?).ok().filter(|&l| l < 8)?;
        }
        Some((out, entries.len() as u8))
    }

    fn keypad(&self) -> Option<Keypad> {
        if !self.matrix {
            return None;
        }
        let (rows, row_count) = Self::lines(self.rows)?;
        let (columns, column_count) = Self::lines(self.columns)?;
        let mut keys = [0; matrix::LINES * matrix::LINES];
        for entry in self.keymap.as_chunks::<4>().0 {
            let value = u32::from_be_bytes(*entry);
            let (row, column) = ((value >> 24) as usize, (value >> 16 & 0xFF) as usize);
            if row < matrix::LINES && column < matrix::LINES {
                keys[row * matrix::LINES + column] = value as u16;
            }
        }
        Some(Keypad {
            rows,
            columns,
            size: (row_count, column_count),
            active_low: self.active_low,
            keys,
        })
    }
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn cstr(data: &[u8], at: usize) -> Option<&[u8]> {
    let rest = data.get(at..)?;
    rest.get(..rest.iter().position(|&b| b == 0)?)
}

/// Longitud total declarada, para saber cuánto leer desde los primeros 8 bytes.
pub fn total_size(header: &[u8]) -> Option<usize> {
    (be32(header, 0)? == MAGIC).then_some(())?;
    usize::try_from(be32(header, 4)?).ok()
}

/// Valor de 1 o 2 celdas.
fn cells(data: &[u8], count: u32) -> Option<u64> {
    match count {
        1 => be32(data, 0).map(u64::from),
        2 => be64(data, 0),
        _ => None,
    }
}

fn add_reg(out: &mut Ranges, reg: &[u8], address: u32, size: u32) -> Option<()> {
    let stride = (address.checked_add(size)? as usize).checked_mul(4)?;
    if stride == 0 {
        return None;
    }
    for entry in reg.chunks_exact(stride) {
        let start = cells(entry, address)?;
        let length = cells(entry.get(address as usize * 4..)?, size)?;
        if length != 0 {
            out.push(start, start.checked_add(length)?).then_some(())?;
        }
    }
    Some(())
}

pub fn parse(blob: &[u8]) -> Option<Machine> {
    let blob = blob.get(..total_size(blob)?)?;
    let mut machine = Machine {
        ram: Ranges::default(),
        reserved: Ranges::default(),
        timebase: 0,
        aia: false,
        iommu: None,
        pci: None,
        bootargs: [0; 128],
        boot_volume: None,
        gpio: None,
        keypad: None,
    };

    // Bloque de reservas de la cabecera, terminado en (0, 0).
    let mut at = be32(blob, 16)? as usize;
    loop {
        let (start, length) = (be64(blob, at)?, be64(blob, at + 8)?);
        if start == 0 && length == 0 {
            break;
        }
        let end = start.checked_add(length)?;
        machine.reserved.push(start, end).then_some(())?;
        at += 16;
    }

    let strings = be32(blob, 12)? as usize;
    let mut at = be32(blob, 8)? as usize;
    let (mut address, mut size) = (2, 1);
    let mut depth = 0;
    let (mut memory, mut reserved) = (false, false);
    let mut node = Node::default();
    loop {
        let token = be32(blob, at)?;
        at += 4;
        match token {
            BEGIN_NODE => {
                machine.pci = machine.pci.or_else(|| node.host());
                machine.keypad = machine.keypad.or_else(|| node.keypad());
                if node.gpio {
                    machine.gpio = machine.gpio.or_else(|| be64(node.reg, 0));
                }
                if node.iommu {
                    machine.iommu = machine.iommu.or_else(|| be64(node.reg, 0));
                }
                node = Node::default();
                let name = cstr(blob, at)?;
                at += (name.len() + 1).next_multiple_of(4);
                depth += 1;
                if depth == 2 {
                    memory = name == b"memory" || name.starts_with(b"memory@");
                    reserved = name == b"reserved-memory";
                }
            }
            END_NODE => {
                machine.pci = machine.pci.or_else(|| node.host());
                machine.keypad = machine.keypad.or_else(|| node.keypad());
                if node.gpio {
                    machine.gpio = machine.gpio.or_else(|| be64(node.reg, 0));
                }
                if node.iommu {
                    machine.iommu = machine.iommu.or_else(|| be64(node.reg, 0));
                }
                node = Node::default();
                depth -= 1;
                if depth == 0 {
                    break;
                }
                if depth == 1 {
                    (memory, reserved) = (false, false);
                }
            }
            PROP => {
                let length = be32(blob, at)? as usize;
                let name = cstr(blob, strings.checked_add(be32(blob, at + 4)? as usize)?)?;
                let value = blob.get(at + 8..)?.get(..length)?;
                at += 8 + length.next_multiple_of(4);
                match name {
                    b"compatible" => {
                        let mut names = value.split(|&b| b == 0);
                        machine.aia |= names.clone().any(|n| n == b"riscv,imsics");
                        node.pci = names.clone().any(|n| n == b"pci-host-ecam-generic");
                        node.gpio = names.clone().any(|n| n == b"arm,pl061");
                        node.iommu = names
                            .clone()
                            .any(|n| n == b"arm,smmu-v3" || n == b"riscv,iommu");
                        node.matrix = names.any(|n| n == b"gpio-matrix-keypad");
                    }
                    b"ranges" => node.ranges = value,
                    b"row-gpios" => node.rows = value,
                    b"col-gpios" => node.columns = value,
                    b"linux,keymap" => node.keymap = value,
                    b"gpio-activelow" | b"gpio-active-low" => node.active_low = true,
                    b"nano,boot-volume" if depth == 1 => {
                        machine.boot_volume = Some((be64(value, 0)?, be64(value, 8)?));
                    }
                    b"bootargs" => {
                        let length = value.len().min(machine.bootargs.len() - 1);
                        machine.bootargs[..length].copy_from_slice(&value[..length]);
                    }
                    _ => {}
                }
                if name == b"reg" {
                    node.reg = value;
                }
                match name {
                    b"#address-cells" if depth == 1 => address = be32(value, 0)?,
                    b"#size-cells" if depth == 1 => size = be32(value, 0)?,
                    b"reg" if memory && depth == 2 => {
                        add_reg(&mut machine.ram, value, address, size)?;
                    }
                    // QEMU repite en `reserved-memory` las celdas de la raíz.
                    b"reg" if reserved && depth == 3 => {
                        add_reg(&mut machine.reserved, value, address, size)?;
                    }
                    b"timebase-frequency" => {
                        machine.timebase = cells(value, (length / 4) as u32)?;
                    }
                    _ => {}
                }
            }
            NOP => {}
            END => break,
            _ => return None,
        }
    }
    Some(machine)
}

/// Convierte la RAM y lo que no se puede usar en el mapa del asignador. Devuelve
/// cuántas regiones escribió, o `None` si no caben.
pub fn regions(
    ram: &[(u64, u64)],
    taken: &[(u64, u64, RegionKind)],
    out: &mut [MemoryRegion],
) -> Option<usize> {
    let mut count = 0;
    let mut push = |start: u64, end: u64, kind| {
        let start = start.next_multiple_of(PAGE_SIZE);
        let pages = (end - end % PAGE_SIZE).saturating_sub(start) / PAGE_SIZE;
        if pages != 0 {
            *out.get_mut(count)? = MemoryRegion::new(start, pages, kind);
            count += 1;
        }
        Some(())
    };
    for &(start, end) in ram {
        let mut at = start;
        while at < end {
            // El primer tramo ocupado que aún afecta a lo que queda.
            let next = taken
                .iter()
                .filter(|t| t.1 > at && t.0 < end)
                .min_by_key(|t| t.0);
            let Some(&(from, to, kind)) = next else {
                push(at, end, RegionKind::Usable)?;
                break;
            };
            let from = from.max(at);
            push(at, from - from % PAGE_SIZE, RegionKind::Usable)?;
            let to = to.min(end).next_multiple_of(PAGE_SIZE);
            push(from - from % PAGE_SIZE, to, kind)?;
            at = to;
        }
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Árbol mínimo: un nodo de memoria, una reserva y la frecuencia.
    fn blob() -> Vec<u8> {
        let strings = b"#address-cells\0#size-cells\0reg\0timebase-frequency\0";
        let mut tree = Vec::new();
        let word = |tree: &mut Vec<u8>, v: u32| tree.extend(v.to_be_bytes());
        let begin = |tree: &mut Vec<u8>, name: &str| {
            tree.extend(1_u32.to_be_bytes());
            tree.extend(name.as_bytes());
            tree.push(0);
            tree.resize(tree.len().next_multiple_of(4), 0);
        };
        let prop = |tree: &mut Vec<u8>, name: u32, value: &[u64], wide: bool| {
            tree.extend(3_u32.to_be_bytes());
            let bytes: Vec<u8> = value
                .iter()
                .flat_map(|&v| {
                    if wide {
                        v.to_be_bytes().to_vec()
                    } else {
                        (v as u32).to_be_bytes().to_vec()
                    }
                })
                .collect();
            tree.extend((bytes.len() as u32).to_be_bytes());
            tree.extend(name.to_be_bytes());
            tree.extend(bytes);
        };
        begin(&mut tree, "");
        prop(&mut tree, 0, &[2], false);
        prop(&mut tree, 15, &[2], false);
        begin(&mut tree, "cpus");
        prop(&mut tree, 31, &[10_000_000], false);
        word(&mut tree, 2);
        begin(&mut tree, "memory@80000000");
        prop(&mut tree, 27, &[0x8000_0000, 0x1000_0000], true);
        word(&mut tree, 2);
        begin(&mut tree, "reserved-memory");
        begin(&mut tree, "firmware@80000000");
        prop(&mut tree, 27, &[0x8000_0000, 0x4_0000], true);
        word(&mut tree, 2);
        word(&mut tree, 2);
        word(&mut tree, 2);
        word(&mut tree, 9);

        let (memreserve, structure) = (40, 56);
        let names = structure + tree.len();
        let header = [
            MAGIC,
            (names + strings.len()) as u32,
            structure as u32,
            names as u32,
            memreserve,
            17,
            16,
            0,
            strings.len() as u32,
            tree.len() as u32,
        ];
        let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_be_bytes()).collect();
        out.extend([0; 16]);
        out.extend(tree);
        out.extend(strings);
        out
    }

    #[test]
    fn finds_the_boot_volume_added_by_the_loader() {
        // Raíz vacía sin reservas.
        let words: [u32; 18] = [
            0xD00D_FEED,
            72,
            56,
            72,
            40,
            17,
            16,
            0,
            0,
            16,
            0,
            0,
            0,
            0,
            1,
            0,
            2,
            9,
        ];
        let blob: alloc::vec::Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut out = [0; 256];
        let length =
            crate::fdt_reserve::with_reservations(&blob, &[], Some((0x1000, 512)), &mut out);
        let machine = parse(&out[..length.unwrap()]).unwrap();
        assert_eq!(machine.boot_volume, Some((0x1000, 512)));
    }

    #[test]
    fn reads_memory_reservations_and_timebase() {
        let machine = parse(&blob()).unwrap();
        assert_eq!(machine.ram.as_slice(), [(0x8000_0000, 0x9000_0000)]);
        assert_eq!(machine.reserved.as_slice(), [(0x8000_0000, 0x8004_0000)]);
        assert_eq!(machine.timebase, 10_000_000);
    }

    #[test]
    fn damaged_trees_do_not_panic() {
        let good = blob();
        for length in 0..good.len() {
            assert!(parse(&good[..length]).is_none(), "{length}");
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xFF;
            let _ = parse(&bad);
        }
    }

    #[test]
    fn splits_ram_around_what_is_taken() {
        let mut out = [MemoryRegion::new(0, 0, RegionKind::Reserved); 8];
        let taken = [
            (0x3000, 0x4800, RegionKind::Kernel),
            (0x1000, 0x2000, RegionKind::Reserved),
            (0x9000, 0xA000, RegionKind::Reserved),
        ];
        let count = regions(&[(0x1000, 0x8000)], &taken, &mut out).unwrap();
        let found: Vec<_> = out[..count]
            .iter()
            .map(|r| (r.start, r.pages, r.kind))
            .collect();
        use RegionKind::{Kernel, Reserved, Usable};
        assert_eq!(
            found,
            [
                (0x1000, 1, Reserved),
                (0x2000, 1, Usable),
                (0x3000, 2, Kernel),
                (0x5000, 3, Usable),
            ]
        );
        assert_eq!(regions(&[(0x1000, 0x8000)], &taken, &mut out[..1]), None);
    }
}
