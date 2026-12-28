//! Discos IDE (PATA y SATA en modo compatible) por PIO y sondeo.
#![no_std]
#![no_main]

use core::arch::asm;
use nano_driver::disk::{self, Kernel, SECTOR, Sectors};
use nano_driver::virtio::{Bus, sleep_ms};
use nano_driver::{FAILED, Host, NOT_MINE, OK, PciDevice, VERSION};
use nano_kernel::pci::ConfigSpace;

#[path = "../../../../../nano-boot/src/intrinsics.rs"]
mod intrinsics;

include!("../../../../../nano-driver/runtime.rs");

const TIMEOUT_MS: u64 = 10_000;
const BUSY: u8 = 0x80;
const REQUEST: u8 = 0x08;
const FAULT: u8 = 0x21;
const IDENTIFY: u8 = 0xEC;

fn inb(port: u16) -> u8 {
    let value;
    // SAFETY: puerto del controlador que este código maneja.
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nostack)) };
    value
}

fn outb(port: u16, value: u8) {
    // SAFETY: como en `inb`.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nostack)) };
}

#[derive(Clone, Copy)]
struct Channel {
    base: u16,
    control: u16,
}

/// El estado es el puerto de estado del canal: leerlo retira el aviso.
extern "C" fn interrupt(status: u64) -> bool {
    inb(status as u16);
    true
}

struct Drive {
    sleep: Option<extern "C" fn()>,
    channel: Channel,
    slave: u8,
    lba48: bool,
    sectors: u64,
    data: u64,
    tsc_khz: u64,
}

impl Drive {
    /// Cuatro lecturas del estado alternativo: el tiempo que pide la norma.
    fn settle(&self) {
        for _ in 0..4 {
            inb(self.channel.control);
        }
    }

    fn wait(&self, wanted: u8) -> Option<()> {
        let status = self.channel.base + 7;
        let mut last = 0;
        sleep_ms(self.sleep, self.tsc_khz, TIMEOUT_MS, || {
            last = inb(status);
            last & BUSY == 0 && (wanted == 0 || last & (wanted | FAULT) != 0)
        })
        .ok()?;
        (last & FAULT == 0).then_some(())
    }

    fn select(&self, bits: u8) {
        outb(self.channel.base + 6, bits | self.slave << 4);
        self.settle();
    }

    fn command(&self, code: u8) {
        outb(self.channel.base + 7, code);
        self.settle();
    }

    fn words(&mut self, at: usize, write: bool) {
        let port = self.channel.base;
        let address = self.data + at as u64;
        // SAFETY: un sector dentro del marco propio; el disco pidió los datos.
        unsafe {
            if write {
                asm!("rep outsw", in("dx") port, inout("rsi") address => _,
                    inout("rcx") SECTOR / 2 => _, options(nostack));
            } else {
                asm!("rep insw", in("dx") port, inout("rdi") address => _,
                    inout("rcx") SECTOR / 2 => _, options(nostack));
            }
        }
    }

    /// `true` si hay un disco ATA; anota su tamaño.
    fn identify(&mut self) -> Option<()> {
        self.select(0xA0);
        for register in 2..6 {
            outb(self.channel.base + register, 0);
        }
        self.command(IDENTIFY);
        // Sin dispositivo el estado es 0, o 0xFF si el canal está libre.
        let status = inb(self.channel.base + 7);
        if status == 0 || status == 0xFF {
            return None;
        }
        self.wait(0)?;
        // Los ATAPI contestan con su firma.
        if inb(self.channel.base + 4) != 0 || inb(self.channel.base + 5) != 0 {
            return None;
        }
        self.wait(REQUEST)?;
        self.words(0, false);
        // SAFETY: el disco acaba de escribir 512 bytes en el marco propio.
        let identity = unsafe { &*(self.data as *const [u16; 256]) };
        self.lba48 = identity[83] & (1 << 10) != 0;
        let word = |index: usize| u64::from(identity[index]);
        self.sectors = if self.lba48 {
            word(100) | word(101) << 16 | word(102) << 32 | word(103) << 48
        } else {
            word(60) | word(61) << 16
        };
        (self.sectors != 0).then_some(())
    }
}

impl Sectors for Drive {
    const CHUNK: usize = 4096;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, Self::CHUNK) }
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        let base = self.channel.base;
        let count = (length / SECTOR) as u8;
        let lba = sector.to_le_bytes();
        self.wait(0)?;
        if self.lba48 {
            self.select(0x40);
            // Primero la parte alta, luego la baja.
            for (register, value) in [(2, 0), (3, lba[3]), (4, lba[4]), (5, lba[5])] {
                outb(base + register, value);
            }
        } else {
            self.select(0xE0 | (lba[3] & 0x0F));
        }
        for (register, value) in [(2, count), (3, lba[0]), (4, lba[1]), (5, lba[2])] {
            outb(base + register, value);
        }
        self.command(match (write, self.lba48) {
            (false, true) => 0x24,
            (false, false) => 0x20,
            (true, true) => 0x34,
            (true, false) => 0x30,
        });
        for at in (0..length).step_by(SECTOR) {
            self.wait(REQUEST)?;
            self.words(at, write);
            self.settle();
        }
        self.wait(0)?;
        if write {
            // Vaciado de la caché.
            self.command(if self.lba48 { 0xEA } else { 0xE7 });
            self.wait(0)?;
        }
        Some(())
    }
}

/// Canal primario o secundario, fijo en modo compatible o en sus BAR.
fn channel(kernel: &mut Kernel, device: PciDevice, index: u8) -> Option<Channel> {
    let native = device.interface & (1 << (2 * index)) != 0;
    if !native {
        let (base, control) = [(0x1F0, 0x3F6), (0x170, 0x376)][usize::from(index)];
        return Some(Channel { base, control });
    }
    let mut port = |bar: u8| {
        let value = kernel.read(device.bus, device.device, device.function, 0x10 + bar * 4);
        (value & 1 != 0 && value & !3 != 0).then_some((value & !3) as u16)
    };
    Some(Channel {
        base: port(2 * index)?,
        control: port(2 * index + 1)? + 2,
    })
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
    if (device.class, device.subclass) != (0x01, 0x01) {
        return NOT_MINE;
    }
    let mut kernel = Kernel(host);
    // Acceso a puertos y maestro de bus.
    let command = kernel.read(device.bus, device.device, device.function, 4) & 0xFFFF;
    kernel.config_write(device.pci(), 4, command | 0b101);
    let tsc_khz = kernel.tsc_khz();
    let mut spare = None;
    for index in 0..2 {
        let Some(channel) = channel(&mut kernel, device, index) else {
            continue;
        };
        // Las líneas antiguas, 14 y 15, solo en modo de compatibilidad. Se piden
        // los dos canales y en orden, que es como el kernel las reparte.
        let native = device.interface & (1 << (2 * index)) != 0;
        let status = u64::from(channel.base + 7);
        let sleeps = !native && (host.on_interrupt)(host.context, status, interrupt);
        if sleeps {
            // Bit 1 a cero: el canal puede interrumpir.
            outb(channel.control, 0);
        }
        for slave in 0..2 {
            let Some(data) = spare.take().or_else(|| kernel.page()) else {
                return FAILED;
            };
            let mut drive = Drive {
                sleep: sleeps.then_some(host.wait),
                channel,
                slave,
                lba48: false,
                sectors: 0,
                data,
                tsc_khz,
            };
            if drive.identify().is_none() {
                spare = Some(data);
            } else if disk::add(host, drive).is_none() {
                return FAILED;
            }
        }
    }
    OK
}
