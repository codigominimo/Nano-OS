//! SMMUv3 de ARM. Cada dispositivo del bus 0 la atraviesa sin traducir hasta
//! que se le confina: desde entonces solo alcanza las páginas que se le mapean.

use crate::vtd::{Memory, wait};
use alloc::vec::Vec;

const IDR0: u64 = 0x00;
const IDR5: u64 = 0x14;
const CR0: u64 = 0x20;
const CR0ACK: u64 = 0x24;
const CR1: u64 = 0x28;
const STRTAB_BASE: u64 = 0x80;
const STRTAB_BASE_CFG: u64 = 0x88;
const CMDQ_BASE: u64 = 0x90;
const CMDQ_PROD: u64 = 0x98;
const CMDQ_CONS: u64 = 0x9C;
const EVENTQ_BASE: u64 = 0xA0;
/// En la segunda página de 64 KiB.
const EVENTQ_PROD: u64 = 0x1_00A8;
const EVENTQ_CONS: u64 = 0x1_00AC;

const SMMUEN: u32 = 1;
const EVENTQEN: u32 = 1 << 2;
const CMDQEN: u32 = 1 << 3;

const CFGI_ALL: u64 = 0x04;
const TLBI_ALL: u64 = 0x30;
const SYNC: u64 = 0x46;

/// Entradas de las colas, en potencias de dos: caben en una página.
const COMMANDS: u32 = 8;
const EVENTS: u32 = 7;

/// Entrada de flujo válida que no traduce.
const BYPASS: u64 = 1 | 0b100 << 1;
/// Traducción de primera etapa con el descriptor de contexto dado.
const TRANSLATE: u64 = 1 | 0b101 << 1;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;
const TABLE: u64 = 0b11;
/// Página normal, compartida, accesible sin privilegio y ya usada.
const PAGE: u64 = 0b11 | 1 << 6 | 3 << 8 | 1 << 10;

struct Domain {
    source: u16,
    table: u64,
}

pub struct Smmu {
    base: u64,
    /// Primer nivel de la tabla de flujos; cada entrada cubre 64.
    streams: u64,
    commands: u64,
    events: u64,
    produced: u32,
    /// Bits de dirección física que declara la unidad.
    output: u64,
    domains: Vec<Domain>,
}

impl Smmu {
    /// Enciende la unidad en `base` sin restringir a nadie.
    pub fn enable(memory: &mut impl Memory, base: u64) -> Result<Self, &'static str> {
        let features = memory.read32(base + IDR0);
        // Primera etapa, tablas AArch64 y tabla de flujos de dos niveles.
        if features & 1 << 1 == 0 || features >> 2 & 0b10 == 0 || features >> 27 & 0b11 == 0 {
            return Err("unsupported SMMU");
        }
        memory.write32(base + CR0, 0);
        wait(|| memory.read32(base + CR0ACK) == 0)?;
        let mut page = || memory.page().ok_or("out of memory");
        let mut this = Self {
            base,
            streams: page()?,
            commands: page()?,
            events: page()?,
            produced: 0,
            output: 0,
            domains: Vec::new(),
        };
        this.output = u64::from(memory.read32(base + IDR5) & 7);
        for index in 0..4 {
            let table = memory.page().ok_or("out of memory")?;
            for entry in 0..64 {
                this.store(memory, table + entry * 64 + 8, 1 << 44);
                this.store(memory, table + entry * 64, BYPASS);
            }
            // Span 7: 2^6 entradas.
            this.store(memory, this.streams + index * 8, table | 7);
        }
        // Tablas y colas en memoria normal y compartida.
        memory.write32(base + CR1, 0x0D75);
        // Dos niveles, 6 bits en el segundo, 8 en total.
        memory.write32(base + STRTAB_BASE_CFG, 1 << 16 | 6 << 6 | 8);
        memory.write(base + STRTAB_BASE, this.streams);
        memory.write(base + CMDQ_BASE, this.commands | u64::from(COMMANDS));
        memory.write32(base + CMDQ_PROD, 0);
        memory.write32(base + CMDQ_CONS, 0);
        this.control(memory, CMDQEN)?;
        this.invalidate(memory)?;
        memory.write(base + EVENTQ_BASE, this.events | u64::from(EVENTS));
        memory.write32(base + EVENTQ_PROD, 0);
        memory.write32(base + EVENTQ_CONS, 0);
        this.control(memory, CMDQEN | EVENTQEN)?;
        this.control(memory, CMDQEN | EVENTQEN | SMMUEN)?;
        Ok(this)
    }

    fn control(&self, memory: &mut impl Memory, value: u32) -> Result<(), &'static str> {
        memory.write32(self.base + CR0, value);
        wait(|| memory.read32(self.base + CR0ACK) == value)
    }

    fn store(&self, memory: &mut impl Memory, address: u64, value: u64) {
        memory.write(address, value);
        memory.flush(address);
    }

    fn command(&mut self, memory: &mut impl Memory, words: [u64; 2]) -> Result<(), &'static str> {
        let at = self.commands + u64::from(self.produced & ((1 << COMMANDS) - 1)) * 16;
        self.store(memory, at, words[0]);
        self.store(memory, at + 8, words[1]);
        // El bit por encima del índice cuenta las vueltas.
        self.produced = (self.produced + 1) & ((2 << COMMANDS) - 1);
        memory.write32(self.base + CMDQ_PROD, self.produced);
        wait(|| memory.read32(self.base + CMDQ_CONS) & ((2 << COMMANDS) - 1) == self.produced)
    }

    /// Olvida configuraciones y traducciones guardadas.
    fn invalidate(&mut self, memory: &mut impl Memory) -> Result<(), &'static str> {
        self.command(memory, [CFGI_ALL, 31])?;
        self.command(memory, [TLBI_ALL, 0])?;
        self.command(memory, [SYNC, 0])
    }

    fn entry(&self, memory: &mut impl Memory, source: u16) -> Result<u64, &'static str> {
        if source > 0xFF {
            return Err("the SMMU only covers bus 0");
        }
        let table = memory.read(self.streams + u64::from(source >> 6) * 8) & ADDRESS;
        Ok(table + u64::from(source & 63) * 64)
    }

    /// Desde ahora `source` solo alcanza lo que se le mapee. Repetirlo no hace
    /// nada.
    pub fn confine(&mut self, memory: &mut impl Memory, source: u16) -> Result<(), &'static str> {
        if self.domains.iter().any(|d| d.source == source) {
            return Ok(());
        }
        let at = self.entry(memory, source)?;
        let context = memory.page().ok_or("out of memory")?;
        let table = memory.page().ok_or("out of memory")?;
        let asid = 1 + self.domains.len() as u64;
        // Direcciones de 39 bits, páginas de 4 KiB, sin la segunda mitad;
        // los fallos se anotan y abortan el acceso.
        let low = 25 | 1 << 8 | 1 << 10 | 3 << 12 | 1 << 30 | 1 << 31;
        let high = self.output | 1 << 9 | 1 << 13 | 1 << 14 | 1 << 15 | asid << 16;
        self.store(memory, context + 8, table);
        self.store(memory, context + 24, 0xFF);
        self.store(memory, context, low | high << 32);
        // Primero ausente: la entrada no debe verse a medias.
        self.store(memory, at, 0);
        self.invalidate(memory)?;
        self.store(memory, at + 8, 1 << 2 | 1 << 4 | 3 << 6 | 1 << 44);
        self.store(memory, at, context | TRANSLATE);
        self.domains.push(Domain { source, table });
        self.invalidate(memory)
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
        for level in (1..3).rev() {
            let at = table + (address >> (12 + 9 * level) & 0x1FF) * 8;
            let entry = memory.read(at);
            table = if entry & TABLE != 0 {
                entry & ADDRESS
            } else {
                let next = memory.page().ok_or("out of memory")?;
                self.store(memory, at, next | TABLE);
                next
            };
        }
        let at = table + (address >> 12 & 0x1FF) * 8;
        self.store(memory, at, address & ADDRESS | PAGE);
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
        self.store(memory, at + 8, 1 << 44);
        self.store(memory, at, BYPASS);
        self.invalidate(memory)
    }

    /// El acceso rechazado más antiguo, `(origen, dirección, motivo)`.
    pub fn fault(&mut self, memory: &mut impl Memory) -> Option<(u16, u64, u8)> {
        let consumed = memory.read32(self.base + EVENTQ_CONS);
        let wrap = (2 << EVENTS) - 1;
        if consumed & wrap == memory.read32(self.base + EVENTQ_PROD) & wrap {
            return None;
        }
        let at = self.events + u64::from(consumed & ((1 << EVENTS) - 1)) * 32;
        let first = memory.read(at);
        let address = memory.read(at + 16);
        memory.write32(self.base + EVENTQ_CONS, (consumed + 1) & wrap);
        Some(((first >> 32) as u16, address, first as u8))
    }
}
