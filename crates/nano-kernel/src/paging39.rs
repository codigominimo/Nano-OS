//! Tablas de páginas de tres niveles y 39 bits: la forma que comparten Sv39
//! (RISC-V) y AArch64 con gránulos de 4 KiB. Solo cambia la codificación.

pub const PAGE: u64 = 1 << 12;
pub const BLOCK: u64 = 1 << 21;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arch {
    Sv39,
    Aarch64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Code,
    ReadOnly,
    Data,
    Device,
}

/// Acceso a las tablas; en el kernel es memoria física mapeada en identidad.
pub trait Tables {
    fn read(&mut self, table: u64, index: usize) -> u64;
    fn write(&mut self, table: u64, index: usize, entry: u64);
    /// Una tabla nueva, a ceros.
    fn alloc(&mut self) -> Option<u64>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    /// Dirección no alineada o fuera de los 39 bits.
    Address,
    NoMemory,
    Taken,
}

impl Arch {
    fn table(self, address: u64) -> u64 {
        match self {
            Arch::Sv39 => ((address >> 12) << 10) | 1,
            Arch::Aarch64 => address | 0b11,
        }
    }

    fn address(self, entry: u64) -> u64 {
        match self {
            Arch::Sv39 => (entry >> 10) << 12,
            Arch::Aarch64 => entry & 0x0000_FFFF_FFFF_F000,
        }
    }

    fn is_table(self, entry: u64) -> bool {
        match self {
            // Válida y sin permisos.
            Arch::Sv39 => entry & 0b1111 == 1,
            Arch::Aarch64 => entry & 0b11 == 0b11,
        }
    }

    /// `page`: hoja del último nivel (en AArch64 se codifica distinto).
    pub fn leaf(self, address: u64, kind: Kind, page: bool) -> u64 {
        match self {
            Arch::Sv39 => {
                // V, R, W, X, A, D.
                let flags = match kind {
                    Kind::Code => 0b0100_1011,
                    Kind::ReadOnly => 0b0100_0011,
                    Kind::Data | Kind::Device => 0b1100_0111,
                };
                ((address >> 12) << 10) | flags
            }
            Arch::Aarch64 => {
                const ACCESSED: u64 = 1 << 10;
                const INNER_SHARED: u64 = 0b11 << 8;
                const READ_ONLY: u64 = 1 << 7;
                /// Índice 1 de MAIR.
                const DEVICE: u64 = 1 << 2;
                const PXN: u64 = 1 << 53;
                const UXN: u64 = 1 << 54;
                let flags = match kind {
                    Kind::Code => INNER_SHARED | READ_ONLY | UXN,
                    Kind::ReadOnly => INNER_SHARED | READ_ONLY | PXN | UXN,
                    Kind::Data => INNER_SHARED | PXN | UXN,
                    Kind::Device => DEVICE | PXN | UXN,
                };
                address | flags | ACCESSED | if page { 0b11 } else { 0b01 }
            }
        }
    }
}

/// Mapea `address` en identidad con un tamaño de [`PAGE`] o [`BLOCK`].
pub fn map(
    tables: &mut impl Tables,
    arch: Arch,
    root: u64,
    address: u64,
    size: u64,
    kind: Kind,
) -> Result<(), MapError> {
    map_at(tables, arch, root, address, address, size, kind)
}

/// Mapea la página o bloque físico `physical` en la dirección `address`.
pub fn map_at(
    tables: &mut impl Tables,
    arch: Arch,
    root: u64,
    address: u64,
    physical: u64,
    size: u64,
    kind: Kind,
) -> Result<(), MapError> {
    // Sv39 extiende el signo del bit 38; AArch64 usa los 39 bits.
    let limit: u64 = match arch {
        Arch::Sv39 => 1 << 38,
        Arch::Aarch64 => 1 << 39,
    };
    let aligned = address.is_multiple_of(size) && physical.is_multiple_of(size);
    if (size != PAGE && size != BLOCK) || !aligned || address >= limit {
        return Err(MapError::Address);
    }
    let last = if size == PAGE { 0 } else { 1 };
    let mut table = root;
    for level in (last + 1..=2).rev() {
        let index = (address >> (12 + 9 * level)) as usize & 511;
        let entry = tables.read(table, index);
        table = if entry == 0 {
            let next = tables.alloc().ok_or(MapError::NoMemory)?;
            tables.write(table, index, arch.table(next));
            next
        } else if arch.is_table(entry) {
            arch.address(entry)
        } else {
            return Err(MapError::Taken);
        };
    }
    let index = (address >> (12 + 9 * last)) as usize & 511;
    if tables.read(table, index) != 0 {
        return Err(MapError::Taken);
    }
    tables.write(table, index, arch.leaf(physical, kind, size == PAGE));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory(Vec<[u64; 512]>);

    impl Tables for Memory {
        fn read(&mut self, table: u64, index: usize) -> u64 {
            self.0[(table / PAGE) as usize][index]
        }
        fn write(&mut self, table: u64, index: usize, entry: u64) {
            self.0[(table / PAGE) as usize][index] = entry;
        }
        fn alloc(&mut self) -> Option<u64> {
            (self.0.len() < 8).then(|| {
                self.0.push([0; 512]);
                (self.0.len() as u64 - 1) * PAGE
            })
        }
    }

    #[test]
    fn maps_pages_and_blocks_for_both_encodings() {
        for arch in [Arch::Sv39, Arch::Aarch64] {
            let mut memory = Memory(vec![[0; 512]]);
            let at = 0x8020_1000;
            map(&mut memory, arch, 0, at, PAGE, Kind::Code).unwrap();
            map(&mut memory, arch, 0, 0x8040_0000, BLOCK, Kind::Data).unwrap();
            assert_eq!(memory.0.len(), 3, "raíz y dos niveles");
            assert_eq!(memory.read(2 * PAGE, 1), arch.leaf(at, Kind::Code, true));
            assert_eq!(
                memory.read(PAGE, 2),
                arch.leaf(0x8040_0000, Kind::Data, false)
            );
            let again = map(&mut memory, arch, 0, at, PAGE, Kind::Data);
            assert_eq!(again, Err(MapError::Taken));
            let inside = map(&mut memory, arch, 0, 0x8040_1000, PAGE, Kind::Data);
            assert_eq!(inside, Err(MapError::Taken));
            let odd = map(&mut memory, arch, 0, at + 1, PAGE, Kind::Data);
            assert_eq!(odd, Err(MapError::Address));
        }
    }

    #[test]
    fn code_is_not_writable_and_data_is_not_executable() {
        assert_eq!(Arch::Sv39.leaf(0, Kind::Code, true) & 0b1100, 0b1000);
        assert_eq!(Arch::Sv39.leaf(0, Kind::Data, true) & 0b1100, 0b0100);
        assert_ne!(Arch::Aarch64.leaf(0, Kind::Code, true) & (1 << 7), 0);
        assert_ne!(Arch::Aarch64.leaf(0, Kind::Data, true) & (1 << 53), 0);
    }
}
