//! Controlador SDHCI (tarjetas SD y memorias eMMC), un bloque cada vez, por
//! PIO y sin interrupciones. Solo la primera ranura de cada controlador.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use nano_driver::disk::{self, Kernel, SECTOR, Sectors, memory_bar};
use nano_driver::sleep::{self, Registers, Sleeper};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const BLOCK: u64 = 0x04;
const ARGUMENT: u64 = 0x08;
const COMMAND: u64 = 0x0C;
const RESPONSE: u64 = 0x10;
const DATA: u64 = 0x20;
const PRESENT: u64 = 0x24;
const HOST_CONTROL: u64 = 0x28;
const POWER: u64 = 0x29;
const CLOCK: u64 = 0x2C;
const TIMEOUT_CONTROL: u64 = 0x2E;
const RESET: u64 = 0x2F;
const STATUS: u64 = 0x30;
const STATUS_ENABLE: u64 = 0x34;
/// Qué sucesos, además de quedar anotados, interrumpen.
const SIGNAL_ENABLE: u64 = 0x38;
const CAPABILITIES: u64 = 0x40;
const HOST_VERSION: u64 = 0xFE;

const COMMAND_DONE: u32 = 1;
const TRANSFER_DONE: u32 = 1 << 1;
const WRITE_READY: u32 = 1 << 4;
const READ_READY: u32 = 1 << 5;
const ERROR: u32 = 1 << 15;

/// Tipos de respuesta del registro de orden.
const NONE: u32 = 0x00;
const LONG: u32 = 0x09;
const UNCHECKED: u32 = 0x02;
const SHORT: u32 = 0x1A;
const SHORT_BUSY: u32 = 0x1B;
const WITH_DATA: u32 = 0x20;
/// Sentido de los datos en el modo de transferencia.
const FROM_CARD: u32 = 1 << 4;

const TIMEOUT_MS: u64 = 5_000;

struct Card {
    sleep: Option<Sleeper>,
    registers: u64,
    data: u64,
    sectors: u64,
    /// Las tarjetas pequeñas se direccionan por bytes.
    by_sector: bool,
    tsc_khz: u64,
}

impl Card {
    fn read32(&self, at: u64) -> u32 {
        // SAFETY: registro mapeado sin caché.
        unsafe { read_volatile((self.registers + at) as *const u32) }
    }

    fn write32(&self, at: u64, value: u32) {
        // SAFETY: como en `read32`.
        unsafe { write_volatile((self.registers + at) as *mut u32, value) }
    }

    fn read16(&self, at: u64) -> u16 {
        // SAFETY: como en `read32`.
        unsafe { read_volatile((self.registers + at) as *const u16) }
    }

    fn write16(&self, at: u64, value: u16) {
        // SAFETY: como en `read32`.
        unsafe { write_volatile((self.registers + at) as *mut u16, value) }
    }

    fn read8(&self, at: u64) -> u8 {
        // SAFETY: como en `read32`.
        unsafe { read_volatile((self.registers + at) as *const u8) }
    }

    fn write8(&self, at: u64, value: u8) {
        // SAFETY: como en `read32`.
        unsafe { write_volatile((self.registers + at) as *mut u8, value) }
    }

    fn wait(&self, ready: impl FnMut() -> bool) -> Option<()> {
        wait_ms(self.tsc_khz, TIMEOUT_MS, ready).ok()
    }

    fn pause(&self, ms: u64) {
        let _ = wait_ms(self.tsc_khz, ms, || false);
    }

    /// `mask`: 1 todo el controlador; 6 las líneas de órdenes y datos.
    fn reset(&self, mask: u8) -> Option<()> {
        self.write8(RESET, mask);
        self.wait(|| self.read8(RESET) & mask == 0)
    }

    /// Espera un aviso y lo borra; ante un error deja las líneas limpias.
    fn event(&self, wanted: u32) -> Option<()> {
        // El suceso queda anotado aunque llegara antes de admitir el aviso.
        sleep::arm(self.sleep);
        let arrived = sleep::until(self.sleep, self.tsc_khz, TIMEOUT_MS, || {
            self.read32(STATUS) & (wanted | ERROR) != 0
        });
        if arrived.is_none() || self.read32(STATUS) & ERROR != 0 {
            let _ = self.reset(6);
            self.write32(STATUS, u32::MAX);
            return None;
        }
        self.write32(STATUS, wanted);
        Some(())
    }

    /// Envía una orden y devuelve las cuatro palabras de respuesta.
    fn command(&self, index: u32, argument: u32, flags: u32, mode: u32) -> Option<[u32; 4]> {
        let lines = if flags & WITH_DATA != 0 || flags == SHORT_BUSY {
            3
        } else {
            1
        };
        self.wait(|| self.read32(PRESENT) & lines == 0)?;
        self.write32(STATUS, u32::MAX);
        self.write32(ARGUMENT, argument);
        self.write32(COMMAND, (index << 8 | flags) << 16 | mode);
        self.event(COMMAND_DONE)?;
        let response = core::array::from_fn(|i| self.read32(RESPONSE + i as u64 * 4));
        // Sin datos, el fin de transferencia marca que la tarjeta quedó libre.
        if flags == SHORT_BUSY {
            self.event(TRANSFER_DONE)?;
        }
        Some(response)
    }

    /// Mueve un bloque de 512 bytes entre la tarjeta y `at`.
    fn block(&self, write: bool, index: u32, argument: u32, at: u64) -> Option<()> {
        self.write32(BLOCK, 1 << 16 | SECTOR as u32);
        let mode = if write { 0 } else { FROM_CARD };
        self.command(index, argument, SHORT | WITH_DATA, mode)?;
        self.event(if write { WRITE_READY } else { READ_READY })?;
        for word in 0..SECTOR as u64 / 4 {
            let memory = (at + word * 4) as *mut u32;
            // SAFETY: `at` es un bloque dentro del marco de datos propio.
            unsafe {
                if write {
                    self.write32(DATA, memory.read_volatile());
                } else {
                    memory.write_volatile(self.read32(DATA));
                }
            }
        }
        self.event(TRANSFER_DONE)
    }

    /// `base` y `target` en kHz.
    fn clock(&self, base: u32, target: u32) -> Option<()> {
        let mut divider = base.div_ceil(2 * target);
        if self.read16(HOST_VERSION) & 0xFF < 2 {
            divider = divider.next_power_of_two().min(0x80);
        }
        let divider = divider.min(0x3FF) as u16;
        self.write16(CLOCK, 0);
        self.write16(CLOCK, (divider & 0xFF) << 8 | (divider >> 8) << 6 | 1);
        self.wait(|| self.read16(CLOCK) & 2 != 0)?;
        self.write16(CLOCK, self.read16(CLOCK) | 4);
        self.pause(2);
        Some(())
    }

    /// Identifica una tarjeta SD; `None` si no responde como tal.
    fn sd(&mut self) -> Option<u32> {
        // Las versiones antiguas no contestan a CMD8.
        let second = self.command(8, 0x1AA, SHORT, 0).is_some();
        let capacity = if second { 1 << 30 } else { 0 };
        let mut ready = 0;
        for _ in 0..200 {
            self.command(55, 0, SHORT, 0)?;
            ready = self.command(41, 0x0030_0000 | capacity, UNCHECKED, 0)?[0];
            if ready & (1 << 31) != 0 {
                break;
            }
            self.pause(10);
        }
        if ready & (1 << 31) == 0 {
            return None;
        }
        self.by_sector = ready & (1 << 30) != 0;
        self.command(2, 0, LONG, 0)?;
        Some(self.command(3, 0, SHORT, 0)?[0] & 0xFFFF_0000)
    }

    /// Identifica una memoria eMMC (o MMC).
    fn mmc(&mut self) -> Option<u32> {
        self.command(0, 0, NONE, 0)?;
        let mut ready = 0;
        for _ in 0..200 {
            ready = self.command(1, 0x40FF_8000, UNCHECKED, 0)?[0];
            if ready & (1 << 31) != 0 {
                break;
            }
            self.pause(10);
        }
        if ready & (1 << 31) == 0 {
            return None;
        }
        self.by_sector = ready & (3 << 29) == 2 << 29;
        self.command(2, 0, LONG, 0)?;
        let address = 1 << 16;
        self.command(3, address, SHORT, 0)?;
        Some(address)
    }

    /// Pone en marcha la tarjeta de la ranura; `None` si no hay una utilizable.
    fn start(&mut self) -> Option<()> {
        // Apagado o inexistente, todo se lee a unos.
        if self.read16(HOST_VERSION) == u16::MAX {
            return None;
        }
        self.reset(1)?;
        self.write32(STATUS_ENABLE, u32::MAX);
        let capabilities = self.read32(CAPABILITIES);
        // Una ranura fija (eMMC soldada) no tiene detección de tarjeta.
        if capabilities >> 30 != 1 {
            wait_ms(self.tsc_khz, 100, || self.read32(PRESENT) & (1 << 16) != 0).ok()?;
        }
        let voltage = if capabilities & (1 << 24) != 0 {
            0x0E
        } else if capabilities & (1 << 25) != 0 {
            0x0C
        } else {
            0x0A
        };
        self.write8(POWER, voltage);
        self.write8(POWER, voltage | 1);
        self.write8(TIMEOUT_CONTROL, 0x0E);
        // Frecuencia base en kHz; si no se declara se supone la mayor habitual.
        let base = match (capabilities >> 8) & 0xFF {
            0 => 200_000,
            mhz => mhz * 1000,
        };
        self.clock(base, 400)?;
        self.command(0, 0, NONE, 0)?;
        let (address, sd) = match self.sd() {
            Some(address) => (address, true),
            None => (self.mmc()?, false),
        };
        let csd = self.command(9, address, LONG, 0)?;
        self.clock(base, 25_000)?;
        self.command(7, address, SHORT_BUSY, 0)?;
        self.command(16, SECTOR as u32, SHORT, 0)?;
        if sd {
            // Bus de 4 bits, obligatorio en SD.
            self.command(55, address, SHORT, 0)?;
            self.command(6, 2, SHORT, 0)?;
            self.write8(HOST_CONTROL, self.read8(HOST_CONTROL) | 2);
        }
        self.sectors = self.capacity(csd, sd)?;
        (self.sectors != 0).then_some(())
    }

    fn capacity(&mut self, csd: [u32; 4], sd: bool) -> Option<u64> {
        // La respuesta larga llega sin el octeto de CRC: bit n del CSD = n - 8.
        let field = |from: u32, bits: u32| {
            let at = from - 8;
            let pair = u64::from(csd[at as usize / 32])
                | u64::from(csd.get(at as usize / 32 + 1).copied().unwrap_or(0)) << 32;
            (pair >> (at % 32)) & ((1 << bits) - 1)
        };
        if sd && field(126, 2) == 1 {
            return Some((field(48, 22) + 1) * 1024);
        }
        let size = field(62, 12);
        // Las eMMC grandes dan su tamaño en el registro extendido.
        if !sd && size == 0xFFF && self.by_sector {
            self.block(false, 8, 0, self.data)?;
            // SAFETY: el registro llenó el primer bloque del marco propio.
            let count = unsafe { ((self.data + 212) as *const u32).read_volatile() };
            return Some(u64::from(count));
        }
        let shift = field(47, 3) + 2 + field(80, 4);
        Some(((size + 1) << shift) / SECTOR as u64)
    }
}

impl Sectors for Card {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; solo se usa dentro de `transfer`.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        for index in 0..length / SECTOR {
            let at = sector + index as u64;
            let address = if self.by_sector {
                at
            } else {
                at * SECTOR as u64
            };
            let command = if write { 24 } else { 17 };
            self.block(
                write,
                command,
                u32::try_from(address).ok()?,
                self.data + (index * SECTOR) as u64,
            )?;
        }
        Some(())
    }
}

/// # Safety
/// Los punteros deben ser válidos durante la llamada, como los entrega el kernel.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nano_driver_entry(host: *const Host, device: *const PciDevice) -> u32 {
    // SAFETY: garantizado por el llamador.
    let (host, device) = unsafe { (&*host, *device) };
    if host.version != VERSION {
        return FAILED;
    }
    if (device.class, device.subclass) != (0x08, 0x05) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    if kernel.map_mmio(base, 0x100).is_err() {
        return FAILED;
    }
    let Some(data) = kernel.page() else {
        return FAILED;
    };
    let events = COMMAND_DONE | TRANSFER_DONE | WRITE_READY | READ_READY | ERROR;
    let interrupt = Registers {
        status: base + STATUS,
        pending: events,
        enable: base + SIGNAL_ENABLE,
        on: events,
        off: 0,
    };
    let mut card = Card {
        sleep: None,
        registers: base,
        data,
        sectors: 0,
        by_sector: false,
        tsc_khz: host.tsc_khz,
    };
    // Una ranura vacía no es un fallo.
    let started = card.start().is_some();
    // El reinicio de `start` borra los registros: el aviso se pide después.
    if started {
        card.sleep = Sleeper::new(host, &mut kernel, interrupt);
    }
    if started && disk::add(host, card).is_none() {
        return FAILED;
    }
    OK
}
