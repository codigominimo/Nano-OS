//! VMware `vmxnet3`: una cola de envío y otra de recepción, por sondeo.

use super::Platform;
use alloc::boxed::Box;
use nano_driver::card::{self, BUFFER, Registers, Ring};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::pci;

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "vmxnet3",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[NETWORK],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &[(0x15AD, 0x07B0)],
    classes: &[],
    ram_kib: 288,
};

// BAR 0: índices de productor.
const INTERRUPT_MASK: u64 = 0x000;
const SEND_PRODUCER: u64 = 0x600;
const RECEIVE_PRODUCER: u64 = 0x800;
// BAR 1: control.
const REVISION: u64 = 0x00;
const UPT_VERSION: u64 = 0x08;
const SHARED: u64 = 0x10;
const SHARED_HIGH: u64 = 0x18;
const COMMAND: u64 = 0x20;
const MAC_LOW: u64 = 0x28;
const MAC_HIGH: u64 = 0x30;

const ACTIVATE: u32 = 0xCAFE_0000;
const RESET: u32 = 0xCAFE_0002;
const UPDATE_FILTER: u32 = 0xCAFE_0003;
const MAGIC: u32 = 0xBABE_FEE1;

/// Entradas de cada anillo: múltiplo de 32.
const ENTRIES: usize = 32;
/// Marca de generación de los descriptores de envío y de recepción.
const SEND_GENERATION: u32 = 1 << 14;
const RECEIVE_GENERATION: u32 = 1 << 31;

struct Card {
    producers: Registers,
    mac: [u8; 6],
    receive: Ring<ENTRIES>,
    /// Segundo anillo de recepción, que la tarjeta exige y queda vacío.
    received: Ring<ENTRIES>,
    send: Ring<ENTRIES>,
    sent: Ring<ENTRIES>,
    /// Generación que se espera o se escribe en cada anillo.
    refill: u32,
    received_generation: u32,
    send_generation: u32,
    sent_generation: u32,
    tsc_khz: u64,
    stuck: bool,
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        loop {
            let [first, _, size, last] = self.received.get(self.received.next);
            if last >> 31 != self.received_generation {
                return None;
            }
            self.received.advance();
            if self.received.next == 0 {
                self.received_generation ^= 1;
            }
            let index = (first as usize & 0xFFF) % ENTRIES;
            let length = (size as usize & 0x3FFF).min(BUFFER).min(frame.len());
            // Entera (`SOP` y `EOP`) y sin error.
            let good = first & (3 << 14) == 3 << 14 && size & (1 << 14) == 0;
            if good {
                frame[..length].copy_from_slice(self.receive.buffer(index, length));
            }
            // Se devuelve en orden; la generación cambia al dar la vuelta.
            let address = self.receive.buffers[index];
            let flags = BUFFER as u32 | (self.refill * RECEIVE_GENERATION);
            let words = [address as u32, (address >> 32) as u32, flags, 0];
            self.receive.set(index, words);
            if index == ENTRIES - 1 {
                self.refill ^= 1;
            }
            self.producers
                .write32(RECEIVE_PRODUCER, ((index + 1) % ENTRIES) as u32);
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
        let address = self.send.buffers[index];
        let flags = length as u32 | (self.send_generation * SEND_GENERATION);
        // Fin de paquete y con aviso de terminado.
        let words = [address as u32, (address >> 32) as u32, flags, 3 << 12];
        self.send.set(index, words);
        self.send.advance();
        if self.send.next == 0 {
            self.send_generation ^= 1;
        }
        self.producers.write32(SEND_PRODUCER, self.send.next as u32);
        let (ring, at, wanted) = (&self.sent, self.sent.next, self.sent_generation);
        self.stuck = !card::settle(self.tsc_khz, 500, || ring.get(at)[3] >> 31 == wanted);
        self.sent.advance();
        if self.sent.next == 0 {
            self.sent_generation ^= 1;
        }
    }
}

/// Escribe `value` (entero) en el desplazamiento `at` de un marco propio.
fn put<T>(page: u64, at: usize, value: T) {
    // SAFETY: desplazamientos fijos dentro de un marco reservado, alineados.
    unsafe { core::ptr::write_volatile((page as usize + at) as *mut T, value) }
}

fn page(platform: &mut Platform) -> Result<u64, &'static str> {
    let frame = platform
        .frames
        .alloc()
        .ok_or("out of memory for the network")?;
    // SAFETY: marco libre recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, 4096) };
    Ok(frame)
}

fn open(platform: &mut Platform, device: pci::Device) -> Result<Card, &'static str> {
    let producers = Registers::open(platform, device, 0, 0x1000)?;
    let control = Registers::open(platform, device, 1, 0x1000)?;
    control.write32(COMMAND, RESET);
    if control.read32(REVISION) & 1 == 0 || control.read32(UPT_VERSION) & 1 == 0 {
        return Err("unsupported vmxnet3 version");
    }
    control.write32(REVISION, 1);
    control.write32(UPT_VERSION, 1);

    let (low, high) = (control.read32(MAC_LOW), control.read32(MAC_HIGH));
    let mut mac = [0; 6];
    mac[..4].copy_from_slice(&low.to_le_bytes());
    mac[4..].copy_from_slice(&(high as u16).to_le_bytes());
    if mac == [0; 6] {
        return Err("no MAC address");
    }

    let mut receive = Ring::new(platform)?;
    // Los anillos sin búferes propios aprovechan los de `Ring`.
    let received = Ring::new(platform)?;
    let send = Ring::new(platform)?;
    let sent = Ring::new(platform)?;
    let (shared, queues, spare) = (page(platform)?, page(platform)?, page(platform)?);
    for index in 0..ENTRIES {
        let address = receive.buffers[index];
        let flags = BUFFER as u32 | RECEIVE_GENERATION;
        receive.set(index, [address as u32, (address >> 32) as u32, flags, 0]);
    }

    // Descriptor de la cola de envío.
    put(queues, 16, send.base);
    put(queues, 32, sent.base);
    put(queues, 56, ENTRIES as u32);
    put(queues, 64, ENTRIES as u32);
    // Y el de recepción, 256 bytes después.
    put(queues, 256 + 16, receive.base);
    put(queues, 256 + 24, spare);
    put(queues, 256 + 32, received.base);
    put(queues, 256 + 56, ENTRIES as u32);
    put(queues, 256 + 60, ENTRIES as u32);
    put(queues, 256 + 64, ENTRIES as u32);

    // Zona compartida.
    put(shared, 0, MAGIC);
    put(shared, 8, 1_u32);
    put(shared, 16, 1_u32);
    put(shared, 20, 1_u32);
    put(shared, 40, queues);
    put(shared, 52, 512_u32);
    put(shared, 56, 1500_u32);
    put(shared, 60, 1_u16);
    put(shared, 62, 1_u8);
    put(shared, 63, 1_u8);
    // Una interrupción declarada y todas desactivadas.
    put(shared, 81, 1_u8);
    put(shared, 108, 1_u32);
    // Lo propio, la difusión y toda la multidifusión.
    put(shared, 120, 0b1101_u32);

    producers.write32(INTERRUPT_MASK, 1);
    control.write32(SHARED, shared as u32);
    control.write32(SHARED_HIGH, (shared >> 32) as u32);
    control.write32(COMMAND, ACTIVATE);
    if control.read32(COMMAND) != 0 {
        return Err("the card rejects the configuration");
    }
    control.write32(COMMAND, UPDATE_FILTER);
    producers.write32(RECEIVE_PRODUCER, 0);
    Ok(Card {
        producers,
        mac,
        receive,
        received,
        send,
        sent,
        refill: 0,
        received_generation: 1,
        send_generation: 1,
        sent_generation: 1,
        tsc_khz: platform.tsc_khz,
        stuck: false,
    })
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
            let card = open(platform, device)?;
            platform.nics.push(Box::new(card));
        }
        Ok(())
    }
}
