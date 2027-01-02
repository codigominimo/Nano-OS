//! Controlador AHCI (discos SATA), una orden cada vez. Las espera dormido hasta
//! su interrupción, o girando si no puede tenerla.
//! Las unidades ópticas y los multiplicadores de puertos se ignoran.
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use nano_driver::disk::{self, Kernel, SECTOR, Sectors, memory_bar};
use nano_driver::virtio::{Bus, sleep_ms, wait_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};

#[cfg(target_arch = "x86_64")]
#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

// Registros del adaptador y de cada puerto.
const CAP2: u64 = 0x24;
const BOHC: u64 = 0x28;
const GHC: u64 = 0x04;
const HBA_IS: u64 = 0x08;
/// Interrupciones del adaptador.
const GHC_IE: u32 = 2;
const PI: u64 = 0x0C;
const PORTS: u64 = 0x100;
const PORT: u64 = 0x80;
const CLB: u64 = 0x00;
const FB: u64 = 0x08;
const IS: u64 = 0x10;
const IE: u64 = 0x14;
/// Las que acaban una orden: FIS de registro o PIO, DMA y error.
const COMPLETIONS: u32 = 0x07 | TASK_ERROR;
const CMD: u64 = 0x18;
const TFD: u64 = 0x20;
const SIG: u64 = 0x24;
const SSTS: u64 = 0x28;
const SERR: u64 = 0x30;
const CI: u64 = 0x38;

const START: u32 = 1;
const FIS_RECEIVE: u32 = 1 << 4;
const FIS_RUNNING: u32 = 1 << 14;
const RUNNING: u32 = 1 << 15;
const BUSY: u32 = 0x88;
const TASK_ERROR: u32 = 1 << 30;

// Distribución del marco de órdenes: lista, FIS recibidas y tabla.
const FIS_AT: u64 = 1024;
const TABLE_AT: u64 = 2048;

const IDENTIFY: u8 = 0xEC;
const READ_DMA: u8 = 0x25;
const WRITE_DMA: u8 = 0x35;
const FLUSH: u8 = 0xEA;
/// Un vaciado de caché puede tardar segundos en un disco real.
const TIMEOUT_MS: u64 = 10_000;

fn read(address: u64) -> u32 {
    // SAFETY: registro mapeado sin caché.
    unsafe { read_volatile(address as *const u32) }
}

fn write(address: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile(address as *mut u32, value) }
}

/// El estado es la base del adaptador. Si avisa, se calla entero: el puerto
/// conserva lo ocurrido para quien esperaba.
extern "C" fn interrupt(base: u64) -> bool {
    let control = read(base + GHC);
    let ours = control & GHC_IE != 0 && read(base + HBA_IS) != 0;
    if ours {
        write(base + GHC, control & !GHC_IE);
    }
    ours
}

/// Cómo dormir hasta la interrupción.
#[derive(Clone, Copy)]
struct Sleep {
    base: u64,
    wait: extern "C" fn(),
}

struct Port {
    sleep: Option<Sleep>,
    registers: u64,
    commands: u64,
    data: u64,
    sectors: u64,
    tsc_khz: u64,
}

impl Port {
    fn wait(&self, ready: impl FnMut() -> bool) -> Option<()> {
        wait_ms(self.tsc_khz, TIMEOUT_MS, ready).ok()
    }

    /// Ejecuta una orden sobre `length` bytes del búfer.
    fn command(&mut self, command: u8, sector: u64, length: usize) -> Option<()> {
        let table = self.commands + TABLE_AT;
        let lba = sector.to_le_bytes();
        let count = ((length / SECTOR) as u16).to_le_bytes();
        #[rustfmt::skip]
        let fis: [u8; 20] = [
            0x27, 0x80, command, 0,
            lba[0], lba[1], lba[2], 0x40,
            lba[3], lba[4], lba[5], 0,
            count[0], count[1], 0, 0,
            0, 0, 0, 0,
        ];
        let regions = u32::from(length != 0);
        let direction = u32::from(command == WRITE_DMA) << 6;
        // SAFETY: cabecera, FIS y región caben en el marco de órdenes propio.
        unsafe {
            let header = self.commands as *mut [u32; 4];
            header.write_volatile([
                5 | direction | (regions << 16),
                0,
                table as u32,
                (table >> 32) as u32,
            ]);
            (table as *mut [u8; 20]).write_volatile(fis);
            let region = (table + 0x80) as *mut [u32; 4];
            region.write_volatile([
                self.data as u32,
                (self.data >> 32) as u32,
                0,
                (length as u32).saturating_sub(1),
            ]);
        }
        let port = self.registers;
        write(port + IS, u32::MAX);
        if let Some(sleep) = self.sleep {
            write(sleep.base + HBA_IS, u32::MAX);
            write(port + IE, COMPLETIONS);
            write(sleep.base + GHC, read(sleep.base + GHC) | GHC_IE);
        }
        fence(Ordering::SeqCst);
        write(port + CI, 1);
        let wait = self.sleep.map(|sleep| sleep.wait);
        sleep_ms(wait, self.tsc_khz, TIMEOUT_MS, || {
            read(port + CI) & 1 == 0 || read(port + IS) & TASK_ERROR != 0
        })
        .ok()?;
        fence(Ordering::SeqCst);
        let failed = read(port + IS) & TASK_ERROR != 0 || read(port + TFD) & 1 != 0;
        (!failed).then_some(())
    }

    fn identify(&mut self) -> Option<()> {
        self.command(IDENTIFY, 0, SECTOR)?;
        let data = self.buffer();
        let word = |n: usize| u16::from_le_bytes([data[n * 2], data[n * 2 + 1]]);
        // Se exigen LBA48 y sectores lógicos de 512 bytes.
        let large_sectors = word(106) & 0xD000 == 0x5000;
        if word(83) & (1 << 10) == 0 || large_sectors {
            return None;
        }
        self.sectors = (0..4).fold(0, |n, i| n | u64::from(word(100 + i)) << (16 * i));
        (self.sectors != 0).then_some(())
    }

    /// Deja el puerto en marcha; `None` si no hay en él un disco utilizable.
    fn open(kernel: &mut Kernel, registers: u64, sleep: Option<Sleep>) -> Option<Self> {
        if read(registers + SSTS) & 0xF != 3 {
            return None;
        }
        let mut port = Self {
            sleep,
            registers,
            commands: 0,
            data: 0,
            sectors: 0,
            tsc_khz: kernel.tsc_khz(),
        };
        // Parar antes de cambiar las direcciones que dejó el firmware.
        write(registers + CMD, read(registers + CMD) & !START);
        port.wait(|| read(registers + CMD) & RUNNING == 0)?;
        write(registers + CMD, read(registers + CMD) & !FIS_RECEIVE);
        port.wait(|| read(registers + CMD) & FIS_RUNNING == 0)?;
        port.commands = kernel.page()?;
        port.data = kernel.page()?;
        for (register, address) in [(CLB, port.commands), (FB, port.commands + FIS_AT)] {
            write(registers + register, address as u32);
            write(registers + register + 4, (address >> 32) as u32);
        }
        write(registers + SERR, u32::MAX);
        write(registers + CMD, read(registers + CMD) | FIS_RECEIVE);
        port.wait(|| read(registers + TFD) & BUSY == 0)?;
        write(registers + CMD, read(registers + CMD) | START);
        // Solo discos: las unidades ópticas tienen otra firma.
        if read(registers + SIG) != 0x101 {
            return None;
        }
        port.identify()?;
        Some(port)
    }
}

impl Sectors for Port {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; el dispositivo no lo usa entre órdenes.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        if write {
            self.command(WRITE_DMA, sector, length)?;
            self.command(FLUSH, 0, 0)
        } else {
            self.command(READ_DMA, sector, length)
        }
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
    // Intel en modo RAID se anuncia como 01.04 con los mismos registros; cada
    // disco del conjunto sale suelto.
    let sata = (device.class, device.subclass, device.interface) == (0x01, 0x06, 0x01);
    let raid = (device.vendor, device.class, device.subclass) == (0x8086, 0x01, 0x04);
    // VMD comparte la clase, pero no es un controlador SATA.
    let vmd = matches!(
        device.id,
        0x201D | 0x28C0 | 0x467F | 0x4C3D | 0xA77F | 0x7D0B | 0xAD0B | 0x9A0B | 0xB06F
    );
    if !sata && (!raid || vmd) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    let Some(base) = memory_bar(&mut kernel, device.pci(), 5) else {
        return FAILED;
    };
    if kernel.map_mmio(base, PORTS + 32 * PORT).is_err() {
        return FAILED;
    }
    // Pedir el adaptador al firmware si lo comparte.
    if read(base + CAP2) & 1 != 0 {
        write(base + BOHC, read(base + BOHC) | 2);
        let _ = wait_ms(host.tsc_khz, 2000, || read(base + BOHC) & 1 == 0);
    }
    write(base + GHC, read(base + GHC) | 1 << 31);
    // Calladas hasta que haya una orden en marcha.
    write(base + GHC, read(base + GHC) & !GHC_IE);
    let sleep = (host.on_interrupt)(host.context, base, interrupt).then_some(Sleep {
        base,
        wait: host.wait,
    });
    let implemented = read(base + PI);
    for index in (0..32).filter(|i| implemented & (1 << i) != 0) {
        let registers = base + PORTS + index * PORT;
        if let Some(port) = Port::open(&mut kernel, registers, sleep)
            && disk::add(host, port).is_none()
        {
            return FAILED;
        }
    }
    OK
}
