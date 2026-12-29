//! Construcción de tablas de páginas x86-64 de 4 niveles en identidad. Es lógica
//! pura (la memoria se abstrae con [`Tables`]) para poder probarla en el host.

const PRESENT: u64 = 1;
pub const WRITE: u64 = 1 << 1;
/// Accesible desde el anillo 3.
pub const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
pub const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const SMALL: u64 = 4096;
const LARGE: u64 = 2 * 1024 * 1024;
/// Mitad baja canónica.
const LIMIT: u64 = 1 << 47;

/// Acceso a las tablas por su dirección física.
pub trait Tables {
    /// Dirección de una tabla nueva, puesta a cero.
    fn alloc(&mut self) -> Option<u64>;
    fn entry(&mut self, table: u64, index: usize) -> &mut u64;
}

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    NoMemory,
    /// La dirección ya estaba mapeada: sería un error de quien llama.
    Overlap,
    BadRange,
}

fn index(address: u64, level: u32) -> usize {
    ((address >> (12 + 9 * level)) & 0x1FF) as usize
}

/// Traducción de una dirección.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Page {
    pub physical: u64,
    /// `WRITE`, `USER` y `NO_EXECUTE` de la hoja.
    pub flags: u64,
    pub size: u64,
}

pub struct Mapper {
    root: u64,
}

impl Mapper {
    pub fn new(tables: &mut impl Tables) -> Result<Self, MapError> {
        Ok(Self {
            root: tables.alloc().ok_or(MapError::NoMemory)?,
        })
    }

    /// Unas tablas ya construidas, para consultarlas.
    pub fn from_root(root: u64) -> Self {
        Self { root }
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    /// Nueva raíz que comparte con esta todo lo ya mapeado. Lo que se añada
    /// después en entradas libres de la raíz es privado de la copia.
    pub fn fork(&self, tables: &mut impl Tables) -> Result<Self, MapError> {
        let root = tables.alloc().ok_or(MapError::NoMemory)?;
        for index in 0..512 {
            let entry = *tables.entry(self.root, index);
            *tables.entry(root, index) = entry;
        }
        Ok(Self { root })
    }

    /// Mapea una página de 4 KiB de `address` a `physical`.
    pub fn map_page(
        &mut self,
        tables: &mut impl Tables,
        address: u64,
        physical: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if !address.is_multiple_of(SMALL) || !physical.is_multiple_of(SMALL) || address >= LIMIT {
            return Err(MapError::BadRange);
        }
        self.page(tables, address, physical, flags, false)
    }

    /// Mapea `start..end` sobre sí mismo, con páginas de 2 MiB cuando caben.
    pub fn map(
        &mut self,
        tables: &mut impl Tables,
        start: u64,
        end: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if !start.is_multiple_of(SMALL) || !end.is_multiple_of(SMALL) || end < start || end > LIMIT
        {
            return Err(MapError::BadRange);
        }
        let mut address = start;
        while address < end {
            let large = address.is_multiple_of(LARGE) && end - address >= LARGE;
            self.page(tables, address, address, flags, large)?;
            address += if large { LARGE } else { SMALL };
        }
        Ok(())
    }

    /// Como [`Mapper::map`], pero dejando fuera los tramos `holes`, que deben ir
    /// ordenados y sin solaparse.
    pub fn map_except(
        &mut self,
        tables: &mut impl Tables,
        start: u64,
        end: u64,
        holes: &[(u64, u64)],
        flags: u64,
    ) -> Result<(), MapError> {
        let mut at = start;
        for &(from, to) in holes {
            if to <= at || from >= end {
                continue;
            }
            if from > at {
                self.map(tables, at, from, flags)?;
            }
            at = to;
        }
        if at < end {
            self.map(tables, at, end, flags)?;
        }
        Ok(())
    }

    fn page(
        &mut self,
        tables: &mut impl Tables,
        address: u64,
        physical: u64,
        flags: u64,
        large: bool,
    ) -> Result<(), MapError> {
        let leaf = if large { 1 } else { 0 };
        let mut table = self.root;
        for level in (leaf + 1..4).rev() {
            let entry = *tables.entry(table, index(address, level));
            table = if entry & PRESENT == 0 {
                let child = tables.alloc().ok_or(MapError::NoMemory)?;
                // Los permisos se restringen en la hoja.
                *tables.entry(table, index(address, level)) =
                    child | PRESENT | WRITE | (flags & USER);
                child
            } else if entry & HUGE != 0 {
                return Err(MapError::Overlap);
            } else {
                entry & ADDRESS
            };
        }
        let slot = tables.entry(table, index(address, leaf));
        if *slot & PRESENT != 0 {
            return Err(MapError::Overlap);
        }
        *slot = physical | flags | PRESENT | if large { HUGE } else { 0 };
        Ok(())
    }

    /// Quita la página de 4 KiB de `address`; quien llama invalida la TLB.
    pub fn unmap(&self, tables: &mut impl Tables, address: u64) {
        let mut table = self.root;
        for level in (1..4).rev() {
            let entry = *tables.entry(table, index(address, level));
            if entry & PRESENT == 0 || entry & HUGE != 0 {
                return;
            }
            table = entry & ADDRESS;
        }
        *tables.entry(table, index(address, 0)) = 0;
    }

    /// La página que cubre `address`, si está mapeada.
    pub fn lookup(&self, tables: &mut impl Tables, address: u64) -> Option<Page> {
        let mut table = self.root;
        for level in (0..4).rev() {
            let entry = *tables.entry(table, index(address, level));
            if entry & PRESENT == 0 {
                return None;
            }
            if level == 0 || entry & HUGE != 0 {
                let size = if level == 0 { SMALL } else { LARGE };
                return Some(Page {
                    physical: (entry & ADDRESS & !(size - 1)) + (address & (size - 1)),
                    flags: entry & (WRITE | USER | NO_EXECUTE),
                    size,
                });
            }
            table = entry & ADDRESS;
        }
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    struct Host(Vec<[u64; 512]>);

    impl Tables for Host {
        fn alloc(&mut self) -> Option<u64> {
            (self.0.len() < 16).then(|| {
                self.0.push([0; 512]);
                self.0.len() as u64 * SMALL
            })
        }
        fn entry(&mut self, table: u64, index: usize) -> &mut u64 {
            &mut self.0[(table / SMALL) as usize - 1][index]
        }
    }

    #[test]
    fn mixes_page_sizes_and_keeps_permissions() {
        let mut host = Host(Vec::new());
        let mut mapper = Mapper::new(&mut host).unwrap();
        mapper
            .map(&mut host, LARGE - SMALL, 2 * LARGE, WRITE | NO_EXECUTE)
            .unwrap();
        let data = WRITE | NO_EXECUTE;
        for (address, size) in [(LARGE - 1, SMALL), (LARGE + 5, LARGE)] {
            let page = Page {
                physical: address,
                flags: data,
                size,
            };
            assert_eq!(mapper.lookup(&mut host, address), Some(page));
        }
        assert_eq!(mapper.lookup(&mut host, 0), None);
        assert_eq!(mapper.lookup(&mut host, 2 * LARGE), None);
    }

    #[test]
    fn a_fork_shares_old_mappings_and_keeps_new_ones_private() {
        let mut host = Host(Vec::new());
        let mut kernel = Mapper::new(&mut host).unwrap();
        kernel.map(&mut host, 0, SMALL, WRITE).unwrap();
        let mut user = kernel.fork(&mut host).unwrap();
        let address = 1 << 46;
        user.map_page(&mut host, address, 5 * SMALL, USER).unwrap();
        let page = user.lookup(&mut host, address + 8).unwrap();
        assert_eq!((page.physical, page.flags), (5 * SMALL + 8, USER));
        assert_eq!(kernel.lookup(&mut host, address), None);
        assert_eq!(user.lookup(&mut host, 0).unwrap().flags, WRITE);
    }

    #[test]
    fn leaves_holes_unmapped() {
        let mut host = Host(Vec::new());
        let mut mapper = Mapper::new(&mut host).unwrap();
        let holes = [(0, SMALL), (3 * SMALL, 4 * SMALL)];
        mapper
            .map_except(&mut host, 0, 6 * SMALL, &holes, 0)
            .unwrap();
        for (page, mapped) in [false, true, true, false, true, true].iter().enumerate() {
            let found = mapper.lookup(&mut host, page as u64 * SMALL);
            assert_eq!(found.is_some(), *mapped, "página {page}");
        }
    }

    #[test]
    fn rejects_overlap_bad_ranges_and_exhaustion() {
        let mut host = Host(Vec::new());
        let mut mapper = Mapper::new(&mut host).unwrap();
        mapper.map(&mut host, 0, LARGE, 0).unwrap();
        assert_eq!(mapper.map(&mut host, 0, SMALL, 0), Err(MapError::Overlap));
        assert_eq!(mapper.map(&mut host, 1, SMALL, 0), Err(MapError::BadRange));
        assert_eq!(
            mapper.map(&mut host, 0, LIMIT + SMALL, 0),
            Err(MapError::BadRange)
        );
        let far = |i: u64| (i << 39, (i << 39) + SMALL);
        let result = (1..10).try_for_each(|i| mapper.map(&mut host, far(i).0, far(i).1, 0));
        assert_eq!(result, Err(MapError::NoMemory));
    }
}
