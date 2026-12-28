//! AMD PCnet-PCI (79C970A y 79C973), la tarjeta de VirtualBox y de máquinas
//! virtuales antiguas. Por puertos, en modo de 32 bits y por sondeo.

use super::Platform;
use alloc::boxed::Box;
use core::arch::asm;
use nano_driver::card::{self, BUFFER, Ring};
use nano_driver::virtio::Bus;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::pci::{self, ConfigSpace};

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "pcnet",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[NETWORK],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &[(0x1022, 0x2000)],
    classes: &[],
    ram_kib: 192,
};

// Puertos en modo de 32 bits.
const RDP: u16 = 0x10;
const RAP: u16 = 0x14;
const RESET: u16 = 0x18;
const BDP: u16 = 0x1C;

const OWN: u32 = 1 << 31;
const ERROR: u32 = 1 << 30;
const WHOLE: u32 = 3 << 24;
const ONES: u32 = 0xF000;

const RECEIVERS: usize = 32;
const SENDERS: usize = 8;

fn inb(port: u16) -> u8 {
    let value;
    // SAFETY: puerto de la tarjeta que este código maneja.
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nostack)) };
    value
}

fn inw(port: u16) -> u16 {
    let value;
    // SAFETY: como en `inb`.
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") value, options(nostack)) };
    value
}

fn inl(port: u16) -> u32 {
    let value;
    // SAFETY: como en `inb`.
    unsafe { asm!("in eax, dx", in("dx") port, out("eax") value, options(nostack)) };
    value
}

fn outl(port: u16, value: u32) {
    // SAFETY: como en `inb`.
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nostack)) };
}

/// Longitud en complemento a dos, con los unos obligatorios.
fn count(length: usize) -> u32 {
    ONES | (length as u32).wrapping_neg() & 0x0FFF
}

/// Interrupciones activadas: hay que repetirlo en cada escritura de CSR0.
const ENABLE_INTERRUPTS: u32 = 0x40;

/// El estado es el puerto base. Solo corre con el kernel parado o el usuario, así
/// que no parte la pareja RAP/RDP de nadie.
extern "C" fn interrupt(base: u64) -> bool {
    let base = base as u16;
    outl(base + RAP, 0);
    let status = inl(base + RDP);
    // Bit 7: hay causa. Las de 8 a 14 se borran escribiendo un uno.
    let ours = status & 0x80 != 0;
    if ours {
        outl(base + RDP, status & 0x7F00 | ENABLE_INTERRUPTS);
    }
    ours
}

struct Card {
    interrupts: u32,
    base: u16,
    mac: [u8; 6],
    receive: Ring<RECEIVERS>,
    send: Ring<SENDERS>,
    tsc_khz: u64,
    /// Un envío sin terminar impide reutilizar su búfer.
    stuck: bool,
}

impl Card {
    fn csr(&self, index: u32) -> u32 {
        outl(self.base + RAP, index);
        inl(self.base + RDP)
    }

    fn set_csr(&self, index: u32, value: u32) {
        outl(self.base + RAP, index);
        outl(self.base + RDP, value);
    }
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        loop {
            let index = self.receive.next;
            let [address, status, message, _] = self.receive.get(index);
            // La tarjeta suelta el descriptor antes de marcar el final de la
            // trama y su longitud: hasta entonces no se toca.
            let complete = status & ERROR != 0 || status & 1 << 24 != 0 && message != 0;
            if status & OWN != 0 || !complete {
                return None;
            }
            // La longitud incluye el CRC.
            let length = (message as usize & 0x0FFF).saturating_sub(4);
            let length = length.min(BUFFER).min(frame.len());
            let good = status & (ERROR | WHOLE) == WHOLE;
            if good {
                frame[..length].copy_from_slice(self.receive.buffer(index, length));
            }
            // La marca de entrega, la última: la tarjeta escribe a la vez.
            self.receive.set(index, [address, 0, 0, 0]);
            self.receive.publish(index, 1, OWN | count(BUFFER));
            self.receive.advance();
            if good {
                return Some(length);
            }
        }
    }

    fn send(&mut self, frame: &[u8]) {
        if self.stuck || frame.len() > FRAME_MAX {
            return;
        }
        let index = self.send.next;
        let length = frame.len().max(60);
        let buffer = self.send.buffer(index, length);
        buffer.fill(0);
        buffer[..frame.len()].copy_from_slice(frame);
        let address = self.send.buffers[index] as u32;
        self.send
            .set(index, [address, OWN | WHOLE | count(length), 0, 0]);
        self.send.advance();
        // Transmitir ya (`TDMD`), sin esperar al sondeo de la tarjeta.
        self.set_csr(0, 0x08 | self.interrupts);
        let ring = &self.send;
        self.stuck = !card::settle(self.tsc_khz, 500, || ring.get(index)[1] & OWN == 0);
    }
}

fn open(platform: &mut Platform, device: pci::Device) -> Result<Card, &'static str> {
    let bar = platform.read(device.bus, device.device, device.function, 0x10);
    if bar & 1 == 0 || bar & !3 == 0 {
        return Err("no I/O registers");
    }
    let base = (bar & !3) as u16;
    // Puertos y maestro de bus.
    let command = platform.read(device.bus, device.device, device.function, 4) & 0xFFFF;
    platform.config_write(device, 4, command | 0b101);

    // La lectura reinicia, esté en modo de 32 o de 16 bits.
    inl(base + RESET);
    inw(base + 0x14);
    let mut mac = [0; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = inb(base + index as u16);
    }
    if mac == [0; 6] || mac == [0xFF; 6] {
        return Err("no MAC address");
    }
    // Una escritura de 32 bits pasa a ese modo.
    outl(base + RDP, 0);

    let mut receive = Ring::new(platform)?;
    let send = Ring::new(platform)?;
    let block = platform
        .frames
        .alloc()
        .ok_or("out of memory for the network")?;
    // La tarjeta solo ve los primeros 4 GiB.
    let high = |&address: &u64| address >> 32 != 0;
    if [block, receive.base, send.base].iter().any(high)
        || receive.buffers.iter().any(high)
        || send.buffers.iter().any(high)
    {
        return Err("memory above 4 GiB");
    }
    for index in 0..RECEIVERS {
        let address = receive.buffers[index] as u32;
        receive.set(index, [address, OWN | count(BUFFER), 0, 0]);
    }
    // Bloque de arranque: tamaños de anillo, MAC, filtro y direcciones.
    let low = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    let top = u32::from(u16::from_le_bytes([mac[4], mac[5]]));
    let words = [
        (RECEIVERS.ilog2()) << 20 | SENDERS.ilog2() << 28,
        low,
        top,
        0,
        0,
        receive.base as u32,
        send.base as u32,
    ];
    // SAFETY: marco recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_volatile(block as *mut [u32; 7], words) };

    let card = Card {
        interrupts: 0,
        base,
        mac,
        receive,
        send,
        tsc_khz: platform.tsc_khz,
        stuck: false,
    };
    // Estructuras de 32 bits (estilo 2).
    outl(base + RAP, 20);
    outl(base + BDP, 2);
    // Rellenar las tramas cortas.
    card.set_csr(4, card.csr(4) | 1 << 11);
    card.set_csr(1, block as u32 & 0xFFFF);
    card.set_csr(2, block as u32 >> 16);
    card.set_csr(0, 0x01);
    if !card::settle(card.tsc_khz, 100, || card.csr(0) & 0x100 != 0) {
        return Err("the card does not initialize");
    }
    // Borrar `IDON` y arrancar.
    card.set_csr(0, 0x0102);
    Ok(card)
}

struct Driver;

pub fn load<'a>() -> Box<dyn Module<Platform<'a>>> {
    Box::new(Driver)
}

impl<'a> Module<Platform<'a>> for Driver {
    fn start(
        &mut self,
        platform: &mut Platform<'a>,
        devices: &[pci::Device],
    ) -> Result<(), &'static str> {
        for &device in devices {
            let mut card = open(platform, device)?;
            if crate::irq::attach(platform, device, u64::from(card.base), interrupt) {
                card.interrupts = ENABLE_INTERRUPTS;
                card.set_csr(0, ENABLE_INTERRUPTS);
            }
            platform.nics.push(Box::new(card));
        }
        Ok(())
    }
}
