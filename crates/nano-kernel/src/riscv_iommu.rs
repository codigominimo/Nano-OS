//! IOMMU de RISC-V. Cada dispositivo del bus 0 la atraviesa sin traducir hasta
//! que se le confina: desde entonces solo alcanza las páginas que se le mapean.

use crate::vtd::{Memory, wait};
use alloc::vec::Vec;

const CAPABILITIES: u64 = 0x00;
const DDTP: u64 = 0x10;
const CQB: u64 = 0x18;
const CQH: u64 = 0x20;
const CQT: u64 = 0x24;
const FQB: u64 = 0x28;
const FQH: u64 = 0x30;
const FQT: u64 = 0x34;
const CQCSR: u64 = 0x48;
const FQCSR: u64 = 0x4C;

const ENABLE: u32 = 1;
const ON: u32 = 1 << 16;
const BUSY: u64 = 1 << 4;
const BARE: u64 = 1;
const TWO_LEVELS: u64 = 3;

const IOTINVAL: u64 = 1;
const IOFENCE: u64 = 2;
const IODIR: u64 = 3;

/// Entradas de cada cola, en potencias de dos: caben en una página.
const COMMANDS: u32 = 8;
const FAULTS: u32 = 7;

const VALID: u64 = 1;
/// Hoja que se lee y escribe sin privilegio, ya usada y modificada.
const PAGE: u64 = 1 | 2 | 4 | 16 | 64 | 128;
const SV39: u64 = 8 << 60;
/// Entrada intermedia. La especificación reserva en ella el bit U, pero QEMU
/// 11.1 rechaza el recorrido si falta.
const TABLE: u64 = VALID | 16;

fn number(address: u64) -> u64 {
    address >> 12 << 10
}

fn address(entry: u64) -> u64 {
    (entry >> 10 & 0x0FFF_FFFF_FFFF) << 12
}

struct Domain {
    source: u16,
    table: u64,
}

pub struct Iommu {
    base: u64,
    /// Primer nivel del directorio de dispositivos.
    directory: u64,
    /// Bytes de cada contexto de dispositivo: 32, o 64 con tablas de MSI.
    context: u64,
    commands: u64,
    faults: u64,
    produced: u32,
    domains: Vec<Domain>,
}

impl Iommu {
    /// Enciende la unidad en `base` sin restringir a nadie.
    pub fn enable(memory: &mut impl Memory, base: u64) -> Result<Self, &'static str> {
        let capabilities = memory.read(base + CAPABILITIES);
        if capabilities & 1 << 9 == 0 {
            return Err("the IOMMU has no Sv39");
        }
        let mut page = || memory.page().ok_or("out of memory");
        let mut this = Self {
            base,
            directory: page()?,
            context: if capabilities & 1 << 22 != 0 { 64 } else { 32 },
            commands: page()?,
            faults: page()?,
            produced: 0,
            domains: Vec::new(),
        };
        this.mode(memory, BARE)?;
        let per_page = 4096 / this.context;
        for index in 0..256 / per_page {
            let table = memory.page().ok_or("out of memory")?;
            for entry in 0..per_page {
                this.store(memory, table + entry * this.context, VALID);
            }
            this.store(memory, this.directory + index * 8, number(table) | VALID);
        }
        memory.write(base + CQB, number(this.commands) | u64::from(COMMANDS - 1));
        memory.write32(base + CQT, 0);
        memory.write32(base + CQCSR, ENABLE);
        wait(|| memory.read32(base + CQCSR) & ON != 0)?;
        memory.write(base + FQB, number(this.faults) | u64::from(FAULTS - 1));
        memory.write32(base + FQH, 0);
        memory.write32(base + FQCSR, ENABLE);
        wait(|| memory.read32(base + FQCSR) & ON != 0)?;
        this.mode(memory, number(this.directory) | TWO_LEVELS)?;
        this.invalidate(memory)?;
        Ok(this)
    }

    fn mode(&self, memory: &mut impl Memory, value: u64) -> Result<(), &'static str> {
        memory.write(self.base + DDTP, value);
        wait(|| memory.read(self.base + DDTP) & BUSY == 0)
    }

    fn store(&self, memory: &mut impl Memory, at: u64, value: u64) {
        memory.write(at, value);
        memory.flush(at);
    }

    fn command(&mut self, memory: &mut impl Memory, word: u64) -> Result<(), &'static str> {
        let at = self.commands + u64::from(self.produced) * 16;
        self.store(memory, at, word);
        self.store(memory, at + 8, 0);
        self.produced = (self.produced + 1) % (1 << COMMANDS);
        memory.write32(self.base + CQT, self.produced);
        wait(|| memory.read32(self.base + CQH) == self.produced)
    }

    /// Olvida contextos y traducciones guardados.
    fn invalidate(&mut self, memory: &mut impl Memory) -> Result<(), &'static str> {
        self.command(memory, IODIR)?;
        self.command(memory, IOTINVAL)?;
        self.command(memory, IOFENCE)
    }

    fn entry(&self, memory: &mut impl Memory, source: u16) -> Result<u64, &'static str> {
        if source > 0xFF {
            return Err("the IOMMU only covers bus 0");
        }
        let per_page = 4096 / self.context;
        let index = u64::from(source);
        let table = address(memory.read(self.directory + index / per_page * 8));
        Ok(table + index % per_page * self.context)
    }

    /// Desde ahora `source` solo alcanza lo que se le mapee. Repetirlo no hace
    /// nada.
    pub fn confine(&mut self, memory: &mut impl Memory, source: u16) -> Result<(), &'static str> {
        if self.domains.iter().any(|d| d.source == source) {
            return Ok(());
        }
        let at = self.entry(memory, source)?;
        let table = memory.page().ok_or("out of memory")?;
        // Primero ausente: el contexto no debe verse a medias.
        self.store(memory, at, 0);
        self.invalidate(memory)?;
        self.store(memory, at + 24, SV39 | table >> 12);
        self.store(memory, at, VALID);
        self.domains.push(Domain { source, table });
        self.invalidate(memory)
    }

    /// Deja que un dispositivo confinado lea y escriba la página `page`.
    pub fn map(
        &mut self,
        memory: &mut impl Memory,
        source: u16,
        page: u64,
    ) -> Result<(), &'static str> {
        let domain = self.domains.iter().find(|d| d.source == source);
        let mut table = domain.ok_or("the device is not confined")?.table;
        for level in (1..3).rev() {
            let at = table + (page >> (12 + 9 * level) & 0x1FF) * 8;
            let entry = memory.read(at);
            table = if entry & VALID != 0 {
                address(entry)
            } else {
                let next = memory.page().ok_or("out of memory")?;
                self.store(memory, at, number(next) | TABLE);
                next
            };
        }
        let at = table + (page >> 12 & 0x1FF) * 8;
        self.store(memory, at, number(page) | PAGE);
        self.invalidate(memory)
    }

    /// Devuelve el dispositivo a la memoria sin restricciones.
    pub fn release(&mut self, memory: &mut impl Memory, source: u16) -> Result<(), &'static str> {
        let Some(index) = self.domains.iter().position(|d| d.source == source) else {
            return Ok(());
        };
        self.domains.remove(index);
        let at = self.entry(memory, source)?;
        self.store(memory, at, 0);
        self.invalidate(memory)?;
        self.store(memory, at + 24, 0);
        self.store(memory, at, VALID);
        self.invalidate(memory)
    }

    /// El acceso rechazado más antiguo, `(origen, dirección, motivo)`.
    pub fn fault(&mut self, memory: &mut impl Memory) -> Option<(u16, u64, u8)> {
        let head = memory.read32(self.base + FQH);
        if head == memory.read32(self.base + FQT) {
            return None;
        }
        let at = self.faults + u64::from(head) * 32;
        let first = memory.read(at);
        let page = memory.read(at + 16);
        memory.write32(self.base + FQH, (head + 1) % (1 << FAULTS));
        Some(((first >> 40) as u16, page, first as u8))
    }
}
