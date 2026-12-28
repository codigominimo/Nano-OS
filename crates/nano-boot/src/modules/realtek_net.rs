//! Tarjetas Realtek por sondeo, con los descriptores que comparten la 8139C+,
//! las gigabit (8168/8111) y las de 2,5 gigabit (8125/8126).

use super::Platform;
use alloc::boxed::Box;
use nano_driver::card::{self, BUFFER, Registers, Ring};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::pci::{self, ConfigSpace};

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "realtek-net",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[NETWORK],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &[
        (0x10EC, 0x8139),
        (0x10EC, 0x8136),
        (0x10EC, 0x8161),
        (0x10EC, 0x8168),
        (0x10EC, 0x8169),
        (0x10EC, 0x8125),
        (0x10EC, 0x8126),
    ],
    classes: &[],
    ram_kib: 192,
};

const MAC: u64 = 0x00;
const TRANSMIT_RING: u64 = 0x20;
const COMMAND: u64 = 0x37;
const INTERRUPTS: u64 = 0x3C;
const TRANSMIT_CONFIG: u64 = 0x40;
const RECEIVE_CONFIG: u64 = 0x44;
const UNLOCK: u64 = 0x50;
const PHY_STATUS: u64 = 0x6C;
const MAX_RECEIVE: u64 = 0xDA;
const C_PLUS: u64 = 0xE0;
const RECEIVE_RING: u64 = 0xE4;
const MAX_TRANSMIT: u64 = 0xEC;

const RESET: u8 = 0x10;
const ENABLE: u8 = 0x0C;

const OWN: u32 = 1 << 31;
const END: u32 = 1 << 30;
const FIRST: u32 = 1 << 29;
const LAST: u32 = 1 << 28;

const RECEIVERS: usize = 32;
const SENDERS: usize = 8;

#[derive(Clone, Copy, PartialEq)]
enum Family {
    /// La 8139C+, que además emula QEMU.
    FastEthernet,
    Gigabit,
    Multigigabit,
}

struct Card {
    registers: Registers,
    family: Family,
    mac: [u8; 6],
    receive: Ring<RECEIVERS>,
    send: Ring<SENDERS>,
    tsc_khz: u64,
    /// Un envío sin terminar impide reutilizar su búfer.
    stuck: bool,
}

/// Descriptor que entrega el búfer en `address` a la tarjeta.
fn owned(index: usize, entries: usize, flags: u32, address: u64) -> [u32; 4] {
    let end = if index == entries - 1 { END } else { 0 };
    [OWN | end | flags, 0, address as u32, (address >> 32) as u32]
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        loop {
            let index = self.receive.next;
            let status = self.receive.get(index)[0];
            if status & OWN != 0 {
                return None;
            }
            // La longitud incluye el CRC.
            let length = (status as usize & 0x1FFF).saturating_sub(4);
            let length = length.min(BUFFER).min(frame.len());
            let whole = status & (FIRST | LAST) == FIRST | LAST;
            if whole {
                frame[..length].copy_from_slice(self.receive.buffer(index, length));
            }
            let address = self.receive.buffers[index];
            let words = owned(index, RECEIVERS, BUFFER as u32, address);
            self.receive.set(index, words);
            self.receive.advance();
            if whole {
                return Some(length);
            }
        }
    }

    fn send(&mut self, frame: &[u8]) {
        if self.stuck || frame.len() > FRAME_MAX {
            return;
        }
        let index = self.send.next;
        // La 8139C+ no rellena las tramas cortas.
        let length = frame.len().max(60);
        let buffer = self.send.buffer(index, length);
        buffer.fill(0);
        buffer[..frame.len()].copy_from_slice(frame);
        let address = self.send.buffers[index];
        let words = owned(index, SENDERS, FIRST | LAST | length as u32, address);
        self.send.set(index, words);
        self.send.advance();
        // Avisar de que hay trabajo: cada familia en su registro.
        match self.family {
            Family::FastEthernet => self.registers.write8(0xD9, 0x40),
            Family::Gigabit => self.registers.write8(0x38, 0x40),
            Family::Multigigabit => self.registers.write16(0x90, 1),
        }
        let ring = &self.send;
        self.stuck = !card::settle(self.tsc_khz, 500, || ring.get(index)[0] & OWN == 0);
    }
}

fn open(platform: &mut Platform, device: pci::Device) -> Result<Card, &'static str> {
    let revision = platform.read(device.bus, device.device, device.function, 8) & 0xFF;
    let family = match device.id {
        0x8139 if revision < 0x20 => return Err("old 8139 without C+ mode"),
        0x8139 => Family::FastEthernet,
        0x8125 | 0x8126 => Family::Multigigabit,
        _ => Family::Gigabit,
    };
    // La 8139C+ tiene los registros en la BAR 1; las demás, en la 2.
    let bar = if family == Family::FastEthernet { 1 } else { 2 };
    let registers = Registers::open(platform, device, bar, 0x100)?;
    let tsc_khz = platform.tsc_khz;
    registers.write8(COMMAND, RESET);
    if !card::settle(tsc_khz, 100, || registers.read8(COMMAND) & RESET == 0) {
        return Err("the card does not finish resetting");
    }
    let mut mac = [0; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = registers.read8(MAC + index as u64);
    }
    if mac == [0; 6] || mac == [0xFF; 6] {
        return Err("no MAC address");
    }

    let mut receive = Ring::new(platform)?;
    let send = Ring::new(platform)?;
    for index in 0..RECEIVERS {
        let address = receive.buffers[index];
        receive.set(index, owned(index, RECEIVERS, BUFFER as u32, address));
    }
    // Sin interrupciones.
    if family == Family::Multigigabit {
        registers.write32(0x38, 0);
    } else {
        registers.write16(INTERRUPTS, 0);
    }
    registers.write8(UNLOCK, 0xC0);
    // Modo C+ (descriptores) en la 8139; en las demás es el único.
    if family == Family::FastEthernet {
        registers.write16(C_PLUS, 3);
    } else {
        registers.write16(MAX_RECEIVE, BUFFER as u16);
        registers.write8(MAX_TRANSMIT, 0x3B);
    }
    registers.write64(TRANSMIT_RING, send.base);
    registers.write64(RECEIVE_RING, receive.base);
    registers.write8(COMMAND, ENABLE);
    registers.write32(TRANSMIT_CONFIG, 0x0300_0700);
    // Lo propio, la difusión y la multidifusión; ráfagas sin límite.
    registers.write32(RECEIVE_CONFIG, 0xE70E);
    registers.write8(UNLOCK, 0);
    if family != Family::FastEthernet {
        card::link(tsc_khz, || registers.read8(PHY_STATUS) & 2 != 0);
    }
    Ok(Card {
        registers,
        family,
        mac,
        receive,
        send,
        tsc_khz,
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
