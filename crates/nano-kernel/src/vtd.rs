//! IOMMU de Intel (VT-d). Cada dispositivo deja pasar toda la memoria hasta
//! que se le confina: desde entonces solo alcanza las páginas que se le mapean.

use alloc::vec::Vec;

/// Memoria física y registros de la unidad, que el kernel ve en identidad.
pub trait Memory {
    /// Una página a cero.
    fn page(&mut self) -> Option<u64>;
    fn read(&mut self, address: u64) -> u64;
    fn write(&mut self, address: u64, value: u64);
    fn read32(&mut self, address: u64) -> u32;
    fn write32(&mut self, address: u64, value: u32);
    /// Saca de la caché lo escrito, para unidades que no la consultan.
    fn flush(&mut self, address: u64);
}

const CAP: u64 = 0x08;
const ECAP: u64 = 0x10;
const GCMD: u64 = 0x18;
const GSTS: u64 = 0x1C;
const RTADDR: u64 = 0x20;
const CCMD: u64 = 0x28;
const FSTS: u64 = 0x34;

const TRANSLATE: u32 = 1 << 31;
const ROOT_POINTER: u32 = 1 << 30;
const WRITE_BUFFER: u32 = 1 << 27;

const PRESENT: u64 = 1;
/// Tipo de traducción de una entrada de contexto: sin traducir.
const PASS_THROUGH: u64 = 2 << 2;
const READ_WRITE: u64 = 3;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
/// Dominio común de los dispositivos sin confinar.
const OPEN: u64 = 1;
const UNITS: usize = 8;
/// Vueltas antes de dar por muerta una unidad.
const PATIENCE: u32 = 10_000_000;

/// Direcciones de las unidades descritas en la tabla ACPI `DMAR`.
pub fn units(dmar: &[u8]) -> impl Iterator<Item = u64> + '_ {
    let mut rest = dmar.get(48..).unwrap_or_default();
    core::iter::from_fn(move || {
        loop {
            let &[kind, high, low, more, ..] = rest else {
                return None;
            };
            let length = usize::from(u16::from_le_bytes([low, more]));
            let entry = rest.get(..length).filter(|_| length >= 4)?;
            rest = &rest[length..];
            // Tipo 0: unidad de reasignación, con su base en el byte 8.
            if [kind, high] == [0, 0]
                && let Some(base) = entry.get(8..16)
            {
                return Some(u64::from_le_bytes(base.try_into().ok()?));
            }
        }
    })
}

#[derive(Clone, Copy, Default)]
struct Unit {
    base: u64,
    capability: u64,
    extended: u64,
}

struct Domain {
    source: u16,
    table: u64,
}

pub struct Vtd {
    units: [Unit; UNITS],
    count: usize,
    root: u64,
    /// Tabla de contexto de los buses sin ningún dispositivo confinado.
    open: u64,
    levels: u32,
    coherent: bool,
    domains: Vec<Domain>,
}

pub(crate) fn wait(mut done: impl FnMut() -> bool) -> Result<(), &'static str> {
    (0..PATIENCE)
        .any(|_| done())
        .then_some(())
        .ok_or("the IOMMU does not answer")
}

impl Vtd {
    /// Enciende la traducción en todas las unidades, sin restringir a nadie.
    pub fn enable(
        memory: &mut impl Memory,
        bases: impl Iterator<Item = u64>,
    ) -> Result<Self, &'static str> {
        let mut units = [Unit::default(); UNITS];
        let mut count = 0;
        // Lo que soportan todas a la vez.
        let (mut widths, mut coherent) = (0b110u64, true);
        for base in bases {
            let unit = units.get_mut(count).ok_or("too many IOMMU units")?;
            *unit = Unit {
                base,
                capability: memory.read(base + CAP),
                extended: memory.read(base + ECAP),
            };
            if unit.extended & 1 << 6 == 0 {
                return Err("the IOMMU has no pass-through");
            }
            widths &= unit.capability >> 8;
            coherent &= unit.extended & 1 != 0;
            count += 1;
        }
        if count == 0 {
            return Err("no IOMMU unit");
        }
        let levels = match widths {
            w if w & 0b100 != 0 => 4,
            w if w & 0b010 != 0 => 3,
            _ => return Err("unsupported IOMMU address width"),
        };
        let this = Self {
            units,
            count,
            root: memory.page().ok_or("out of memory")?,
            open: memory.page().ok_or("out of memory")?,
            levels,
            coherent,
            domains: Vec::new(),
        };
        for function in 0..256 {
            let at = this.open + function * 16;
            this.store(memory, at + 8, this.width() | OPEN << 8);
            this.store(memory, at, PASS_THROUGH | PRESENT);
        }
        for bus in 0..256 {
            this.store(memory, this.root + bus * 16, this.open | PRESENT);
        }
        for index in 0..this.count {
            let unit = this.units[index];
            flush_writes(memory, unit)?;
            memory.write(unit.base + RTADDR, this.root);
            command(memory, unit, ROOT_POINTER)?;
            invalidate(memory, unit)?;
            command(memory, unit, TRANSLATE)?;
        }
        Ok(this)
    }

    fn width(&self) -> u64 {
        u64::from(self.levels - 2)
    }

    fn store(&self, memory: &mut impl Memory, address: u64, value: u64) {
        memory.write(address, value);
        if !self.coherent {
            memory.flush(address);
        }
    }

    fn apply(&self, memory: &mut impl Memory) -> Result<(), &'static str> {
        for &unit in &self.units[..self.count] {
            flush_writes(memory, unit)?;
            invalidate(memory, unit)?;
        }
        Ok(())
    }

    /// La entrada de contexto de `source`, dando a su bus una tabla propia.
    fn context(&mut self, memory: &mut impl Memory, source: u16) -> Result<u64, &'static str> {
        let entry = self.root + u64::from(source >> 8) * 16;
        let mut table = memory.read(entry) & ADDRESS;
        if table == self.open {
            table = memory.page().ok_or("out of memory")?;
            for word in 0..512 {
                let value = memory.read(self.open + word * 8);
                self.store(memory, table + word * 8, value);
            }
            self.store(memory, entry, table | PRESENT);
        }
        Ok(table + u64::from(source & 0xFF) * 16)
    }

    /// Desde ahora `source` (`bus << 8 | devfn`) solo alcanza lo que se le
    /// mapee. Repetirlo no hace nada.
    pub fn confine(&mut self, memory: &mut impl Memory, source: u16) -> Result<(), &'static str> {
        if self.domains.iter().any(|d| d.source == source) {
            return Ok(());
        }
        let table = memory.page().ok_or("out of memory")?;
        let at = self.context(memory, source)?;
        let id = OPEN + 1 + self.domains.len() as u64;
        // Primero ausente: la entrada no debe verse a medias.
        self.store(memory, at, 0);
        self.store(memory, at + 8, self.width() | id << 8);
        self.store(memory, at, table | PRESENT);
        self.domains.push(Domain { source, table });
        self.apply(memory)
    }

    /// Deja que un dispositivo confinado lea y escriba la página `address`.
    pub fn map(
        &mut self,
        memory: &mut impl Memory,
        source: u16,
        address: u64,
    ) -> Result<(), &'static str> {
        let domain = self.domains.iter().find(|d| d.source == source);
        let mut table = domain.ok_or("the device is not confined")?.table;
        for level in (1..self.levels).rev() {
            let at = table + (address >> (12 + 9 * level) & 0x1FF) * 8;
            let entry = memory.read(at);
            table = if entry & READ_WRITE != 0 {
                entry & ADDRESS
            } else {
                let next = memory.page().ok_or("out of memory")?;
                self.store(memory, at, next | READ_WRITE);
                next
            };
        }
        let at = table + (address >> 12 & 0x1FF) * 8;
        self.store(memory, at, address & ADDRESS | READ_WRITE);
        self.apply(memory)
    }

    /// Devuelve el dispositivo a la memoria sin restricciones.
    pub fn release(&mut self, memory: &mut impl Memory, source: u16) -> Result<(), &'static str> {
        let Some(index) = self.domains.iter().position(|d| d.source == source) else {
            return Ok(());
        };
        self.domains.remove(index);
        let at = self.context(memory, source)?;
        self.store(memory, at, 0);
        self.store(memory, at + 8, self.width() | OPEN << 8);
        self.store(memory, at, PASS_THROUGH | PRESENT);
        self.apply(memory)
    }

    /// El acceso rechazado más antiguo, `(origen, dirección, motivo)`, que
    /// queda anotado como visto.
    pub fn fault(&mut self, memory: &mut impl Memory) -> Option<(u16, u64, u8)> {
        for unit in &self.units[..self.count] {
            if memory.read32(unit.base + FSTS) & 2 == 0 {
                continue;
            }
            let records = unit.base + (unit.capability >> 24 & 0x3FF) * 16;
            let count = (unit.capability >> 40 & 0xFF) + 1;
            for index in 0..count {
                let at = records + index * 16;
                let high = memory.read(at + 8);
                if high & 1 << 63 != 0 {
                    let address = memory.read(at) & !0xFFF;
                    memory.write(at + 8, 1 << 63);
                    memory.write32(unit.base + FSTS, 1);
                    return Some((high as u16, address, (high >> 32) as u8));
                }
            }
        }
        None
    }
}

/// Una orden global, conservando lo que ya estaba encendido.
fn command(memory: &mut impl Memory, unit: Unit, bit: u32) -> Result<(), &'static str> {
    // Los bits de orden de un solo uso no se repiten.
    let on = memory.read32(unit.base + GSTS) & (TRANSLATE | 1 << 26 | 1 << 25);
    memory.write32(unit.base + GCMD, on | bit);
    wait(|| {
        let status = memory.read32(unit.base + GSTS);
        // El del búfer de escritura se apaga al acabar; los demás se encienden.
        (status & bit != 0) != (bit == WRITE_BUFFER)
    })
}

fn flush_writes(memory: &mut impl Memory, unit: Unit) -> Result<(), &'static str> {
    if unit.capability & 1 << 4 == 0 {
        return Ok(());
    }
    command(memory, unit, WRITE_BUFFER)
}

/// Olvida todo lo que la unidad tenga en caché: contextos y traducciones.
fn invalidate(memory: &mut impl Memory, unit: Unit) -> Result<(), &'static str> {
    memory.write(unit.base + CCMD, 1 << 63 | 1 << 61);
    wait(|| memory.read(unit.base + CCMD) & 1 << 63 == 0)?;
    let iotlb = unit.base + (unit.extended >> 8 & 0x3FF) * 16 + 8;
    memory.write(iotlb, 1 << 63 | 1 << 60);
    wait(|| memory.read(iotlb) & 1 << 63 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;

    const BASE: u64 = 0xFED9_0000;

    /// Una unidad que obedece al instante.
    struct Fake {
        words: BTreeMap<u64, u64>,
        next: u64,
    }

    impl Memory for Fake {
        fn page(&mut self) -> Option<u64> {
            self.next += 0x1000;
            Some(self.next)
        }
        fn read(&mut self, address: u64) -> u64 {
            *self.words.get(&address).unwrap_or(&0)
        }
        fn write(&mut self, address: u64, value: u64) {
            // Las órdenes de invalidar se dan por hechas.
            let done = address == BASE + CCMD || address == BASE + 0xF8;
            self.words.insert(address, value & !(u64::from(done) << 63));
        }
        fn read32(&mut self, address: u64) -> u32 {
            self.read(address) as u32
        }
        fn write32(&mut self, address: u64, value: u32) {
            self.words.insert(address, value.into());
            if address == BASE + GCMD {
                self.words.insert(BASE + GSTS, value.into());
            }
        }
        fn flush(&mut self, _: u64) {}
    }

    fn walk(memory: &mut Fake, source: u16, address: u64) -> Option<u64> {
        let root = memory.read(BASE + RTADDR);
        let buses = memory.read(root + u64::from(source >> 8) * 16) & ADDRESS;
        let context = memory.read(buses + u64::from(source & 0xFF) * 16);
        if context & (3 << 2) == PASS_THROUGH {
            return Some(address);
        }
        let mut table = context & ADDRESS;
        for level in (0..4).rev() {
            let entry = memory.read(table + (address >> (12 + 9 * level) & 0x1FF) * 8);
            if entry & READ_WRITE == 0 {
                return None;
            }
            table = entry & ADDRESS;
        }
        Some(table)
    }

    #[test]
    fn confines_and_releases() {
        let mut memory = Fake {
            words: BTreeMap::new(),
            next: 0x10_0000,
        };
        memory.words.insert(BASE + CAP, 0b100 << 8);
        memory.words.insert(BASE + ECAP, 1 << 6 | 0x0F << 8);
        let mut vtd = Vtd::enable(&mut memory, [BASE].into_iter()).unwrap();
        assert_ne!(memory.read32(BASE + GSTS) & TRANSLATE, 0);
        assert_eq!(walk(&mut memory, 0x0018, 0x5000), Some(0x5000));

        vtd.confine(&mut memory, 0x0018).unwrap();
        assert_eq!(walk(&mut memory, 0x0018, 0x5000), None);
        vtd.map(&mut memory, 0x0018, 0x5000).unwrap();
        assert_eq!(walk(&mut memory, 0x0018, 0x5000), Some(0x5000));
        assert_eq!(walk(&mut memory, 0x0018, 0x6000), None);
        // El resto, también en el mismo bus, sigue igual.
        assert_eq!(walk(&mut memory, 0x0020, 0x6000), Some(0x6000));
        assert_eq!(walk(&mut memory, 0x0118, 0x6000), Some(0x6000));

        vtd.release(&mut memory, 0x0018).unwrap();
        assert_eq!(walk(&mut memory, 0x0018, 0x6000), Some(0x6000));
    }

    #[test]
    fn reads_the_units() {
        let mut dmar = vec![0; 48];
        dmar.extend([1, 0, 8, 0, 0, 0, 0, 0]);
        dmar.extend([0, 0, 16, 0, 1, 0, 0, 0]);
        dmar.extend(BASE.to_le_bytes());
        assert_eq!(units(&dmar).collect::<Vec<_>>(), [BASE]);
    }
}
