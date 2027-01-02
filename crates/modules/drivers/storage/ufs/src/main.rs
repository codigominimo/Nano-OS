//! Controlador UFS (UFSHCI por PCI), una orden cada vez y por sondeo. Cada
//! unidad lógica es un disco; suelen tener bloques de 4 KiB.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{self, Kernel, SECTOR, Sectors, memory_bar};
use nano_driver::virtio::{Bus, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const IS: u64 = 0x20;
const HCS: u64 = 0x30;
const HCE: u64 = 0x34;
const UTRLBA: u64 = 0x50;
const UTRLDBR: u64 = 0x58;
const UTRLRSR: u64 = 0x60;
const UTMRLBA: u64 = 0x70;
const UTMRLRSR: u64 = 0x80;
const UICCMD: u64 = 0x90;
const UCMDARG1: u64 = 0x94;

/// Fin de una orden al enlace.
const UIC_DONE: u32 = 1 << 10;
const DEVICE_PRESENT: u32 = 1;
const UIC_READY: u32 = 1 << 3;
const LINK_STARTUP: u32 = 0x16;

// Distribución del marco de órdenes: petición, respuesta y región de datos.
const RESPONSE_AT: u64 = 512;
const REGIONS_AT: u64 = 1024;

const NOP_OUT: u8 = 0x00;
const COMMAND: u8 = 0x01;
const QUERY: u8 = 0x16;
const READ_FLAG: u8 = 0x05;
const SET_FLAG: u8 = 0x06;
const DEVICE_INIT: u8 = 0x01;
const TIMEOUT_MS: u64 = 10_000;

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    None = 0,
    ToDevice = 1,
    FromDevice = 2,
}

fn read(address: u64) -> u32 {
    // SAFETY: registro mapeado sin caché.
    unsafe { read_volatile(address as *const u32) }
}

fn write(address: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile(address as *mut u32, value) }
}

/// La lista de peticiones, de la que solo se usa la primera ranura.
#[derive(Clone, Copy)]
struct Host0 {
    registers: u64,
    list: u64,
    order: u64,
    tsc_khz: u64,
}

impl Host0 {
    fn wait(&self, ready: impl FnMut() -> bool) -> Option<()> {
        wait_ms(self.tsc_khz, TIMEOUT_MS, ready).ok()
    }

    fn response(&self, at: u64) -> u8 {
        // SAFETY: dentro del marco de órdenes propio.
        unsafe { read_volatile((self.order + RESPONSE_AT + at) as *const u8) }
    }

    /// Envía una petición de 32 bytes con `length` bytes de datos en `data`.
    fn send(&self, request: [u8; 32], direction: Direction, data: u64, length: u32) -> Option<()> {
        let regions = u32::from(length != 0);
        // SAFETY: petición, respuesta, región y descriptor caben en marcos propios.
        unsafe {
            core::ptr::write_bytes(self.order as *mut u8, 0, 4096);
            (self.order as *mut [u8; 32]).write_volatile(request);
            ((self.order + REGIONS_AT) as *mut [u32; 4]).write_volatile([
                data as u32,
                (data >> 32) as u32,
                0,
                length.saturating_sub(1),
            ]);
            (self.list as *mut [u32; 8]).write_volatile([
                1 << 28 | (direction as u32) << 25 | 1 << 24,
                0,
                0x0F,
                0,
                self.order as u32,
                (self.order >> 32) as u32,
                ((RESPONSE_AT / 4) as u32) << 16 | (RESPONSE_AT / 4) as u32,
                ((REGIONS_AT / 4) as u32) << 16 | regions,
            ]);
        }
        write(self.registers + IS, u32::MAX);
        fence(Ordering::SeqCst);
        write(self.registers + UTRLDBR, 1);
        self.wait(|| read(self.registers + UTRLDBR) & 1 == 0)?;
        fence(Ordering::SeqCst);
        // SAFETY: como arriba; el controlador ya devolvió la ranura.
        let status = unsafe { read_volatile((self.list + 8) as *const u32) };
        (status & 0xFF == 0).then_some(())
    }

    fn query(&self, write: bool, opcode: u8) -> Option<u8> {
        let mut request = [0; 32];
        request[0] = QUERY;
        request[5] = if write { 0x81 } else { 0x01 };
        request[12] = opcode;
        request[13] = DEVICE_INIT;
        self.send(request, Direction::None, 0, 0)?;
        (self.response(6) == 0).then(|| self.response(23))
    }

    /// Una orden SCSI; `None` si no la acepta.
    fn scsi(
        &self,
        unit: u8,
        cdb: [u8; 16],
        direction: Direction,
        data: u64,
        length: u32,
    ) -> Option<()> {
        let mut request = [0; 32];
        request[0] = COMMAND;
        request[1] = match direction {
            Direction::FromDevice => 0x40,
            Direction::ToDevice => 0x20,
            Direction::None => 0,
        };
        request[2] = unit;
        request[12..16].copy_from_slice(&length.to_be_bytes());
        request[16..].copy_from_slice(&cdb);
        self.send(request, direction, data, length)?;
        (self.response(7) == 0).then_some(())
    }

    /// Reinicia el controlador, levanta el enlace y despierta el dispositivo.
    fn start(&mut self, kernel: &mut Kernel) -> Option<()> {
        let registers = self.registers;
        write(registers + HCE, 0);
        self.wait(|| read(registers + HCE) & 1 == 0)?;
        write(registers + HCE, 1);
        self.wait(|| read(registers + HCE) & 1 != 0 && read(registers + HCS) & UIC_READY != 0)?;
        write(registers + IS, u32::MAX);
        for argument in 0..3 {
            write(registers + UCMDARG1 + argument * 4, 0);
        }
        write(registers + UICCMD, LINK_STARTUP);
        self.wait(|| read(registers + IS) & UIC_DONE != 0)?;
        if read(registers + UCMDARG1 + 4) & 0xFF != 0 {
            return None;
        }
        self.wait(|| read(registers + HCS) & DEVICE_PRESENT != 0)?;
        self.list = kernel.page()?;
        self.order = kernel.page()?;
        let management = kernel.page()?;
        for (register, address) in [(UTRLBA, self.list), (UTMRLBA, management)] {
            write(registers + register, address as u32);
            write(registers + register + 4, (address >> 32) as u32);
        }
        write(registers + UTMRLRSR, 1);
        write(registers + UTRLRSR, 1);
        let mut ping = [0; 32];
        ping[0] = NOP_OUT;
        self.send(ping, Direction::None, 0, 0)?;
        self.query(true, SET_FLAG)?;
        // El dispositivo baja la marca cuando está listo.
        self.wait(|| self.query(false, READ_FLAG) == Some(0))
    }
}

struct Unit {
    host: Host0,
    unit: u8,
    /// Lo que ve el kernel.
    data: u64,
    /// Un bloque del disco, para lo que no va alineado.
    block: u64,
    /// Sectores de 512 bytes por bloque.
    per: u64,
    sectors: u64,
}

impl Unit {
    fn open(kernel: &mut Kernel, host: Host0, unit: u8) -> Option<Self> {
        let block = kernel.page()?;
        let ready = || host.scsi(unit, [0; 16], Direction::None, 0, 0);
        // La primera orden suele avisar del reinicio.
        ready().or_else(ready)?;
        let mut capacity = [0; 16];
        capacity[0] = 0x25;
        host.scsi(unit, capacity, Direction::FromDevice, block, 8)?;
        // SAFETY: marco propio que el dispositivo acaba de rellenar.
        let [last, size] = unsafe { (block as *const [u32; 2]).read_volatile() }.map(u32::from_be);
        let size = size as usize;
        if !(SECTOR..=4096).contains(&size) || !size.is_power_of_two() || last == u32::MAX {
            return None;
        }
        let per = (size / SECTOR) as u64;
        Some(Self {
            host,
            unit,
            data: kernel.page()?,
            block,
            per,
            sectors: (u64::from(last) + 1) * per,
        })
    }

    /// Mueve `blocks` bloques desde el `first` entre el disco y `data`.
    fn blocks(&self, write: bool, first: u64, blocks: u16, data: u64) -> Option<()> {
        let mut cdb = [0; 16];
        cdb[0] = if write { 0x2A } else { 0x28 };
        cdb[2..6].copy_from_slice(&u32::try_from(first).ok()?.to_be_bytes());
        cdb[7..9].copy_from_slice(&blocks.to_be_bytes());
        let direction = if write {
            Direction::ToDevice
        } else {
            Direction::FromDevice
        };
        let length = u32::from(blocks) * (self.per as u32) * SECTOR as u32;
        self.host.scsi(self.unit, cdb, direction, data, length)
    }
}

impl Sectors for Unit {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; el dispositivo no lo usa entre órdenes.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        let size = self.per as usize * SECTOR;
        let mut done = 0;
        while done < length {
            let at = sector + (done / SECTOR) as u64;
            let skip = (at % self.per) as usize * SECTOR;
            let part = (size - skip).min(length - done);
            let first = at / self.per;
            if part == size {
                self.blocks(write, first, 1, self.data + done as u64)?;
            } else {
                // Solo parte de un bloque: se lee entero y, al escribir, se
                // devuelve entero.
                self.blocks(false, first, 1, self.block)?;
                let (inside, outside) = (self.block + skip as u64, self.data + done as u64);
                let (from, to) = if write {
                    (outside, inside)
                } else {
                    (inside, outside)
                };
                // SAFETY: dos marcos propios y distintos, dentro de sus límites.
                unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, part) };
                if write {
                    self.blocks(true, first, 1, self.block)?;
                }
            }
            done += part;
        }
        if write {
            let mut flush = [0; 16];
            flush[0] = 0x35;
            self.host.scsi(self.unit, flush, Direction::None, 0, 0)?;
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
    if (device.class, device.subclass) != (0x01, 0x09) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(registers) = memory_bar(&mut kernel, device.pci(), 0) else {
        return FAILED;
    };
    if kernel.map_mmio(registers, 0x100).is_err() {
        return FAILED;
    }
    let mut controller = Host0 {
        registers,
        list: 0,
        order: 0,
        tsc_khz: host.tsc_khz,
    };
    if controller.start(&mut kernel).is_none() {
        return FAILED;
    }
    for unit in 0..8 {
        if let Some(found) = Unit::open(&mut kernel, controller, unit)
            && disk::add(host, found).is_none()
        {
            return FAILED;
        }
    }
    OK
}
