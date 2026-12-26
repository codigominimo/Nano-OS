//! Tarjetas Intel por sondeo. Dos familias: la clásica (e1000, e1000e y las
//! I21x de los chipsets) y la de colas avanzadas (82576, I210, I350 e I22x).

use super::Platform;
use super::card::{self, BUFFER, Registers, Ring};
use alloc::boxed::Box;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::net::{FRAME_MAX, Nic};
use nano_kernel::pci;

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

const CLASSIC: [u16; 66] = [
    // 8254x.
    0x100E, 0x100F, 0x1004, 0x1076, 0x1077, 0x1078, 0x1079, 0x107C, // 8257x y 8258x.
    0x105E, 0x105F, 0x10A4, 0x10B9, 0x10D3, 0x10F6, 0x10EA, 0x10EB, 0x10EF, 0x10F0, 0x1502, 0x1503,
    // I217 e I218.
    0x153A, 0x153B, 0x155A, 0x1559, 0x15A0, 0x15A1, 0x15A2, 0x15A3, // I219.
    0x156F, 0x1570, 0x15B7, 0x15B8, 0x15B9, 0x15BB, 0x15BC, 0x15BD, 0x15BE, 0x15D6, 0x15D7, 0x15D8,
    0x15DF, 0x15E0, 0x15E1, 0x15E2, 0x15E3, 0x0D4C, 0x0D4D, 0x0D4E, 0x0D4F, 0x0D53, 0x0D55, 0x15F4,
    0x15F5, 0x15F9, 0x15FA, 0x15FB, 0x15FC, 0x1A1C, 0x1A1D, 0x1A1E, 0x1A1F, 0x550A, 0x550B, 0x550C,
    0x550D, 0x57A0,
];

const ADVANCED: [u16; 22] = [
    // 82576, I350 e I210.
    0x10C9, 0x10E6, 0x10E7, 0x1521, 0x1522, 0x1523, 0x1524, 0x1533, 0x1536, 0x1537, 0x1538, 0x1539,
    0x157B, 0x157C, // I225 e I226.
    0x15F2, 0x15F3, 0x0D9F, 0x125B, 0x125C, 0x125D, 0x3100, 0x3101,
];

const COUNT: usize = CLASSIC.len() + ADVANCED.len();

const fn hardware() -> [(u16, u16); COUNT] {
    let mut all = [(0x8086, 0); COUNT];
    let mut at = 0;
    while at < COUNT {
        all[at].1 = if at < CLASSIC.len() {
            CLASSIC[at]
        } else {
            ADVANCED[at - CLASSIC.len()]
        };
        at += 1;
    }
    all
}

const HARDWARE: [(u16, u16); COUNT] = hardware();

pub static MANIFEST: Manifest = Manifest {
    name: "intel-net",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[NETWORK],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &HARDWARE,
    classes: &[],
    ram_kib: 192,
};

const CTRL: u64 = 0x0000;
const STATUS: u64 = 0x0008;
const MDIC: u64 = 0x0020;
const IMC: u64 = 0x00D8;
const RCTL: u64 = 0x0100;
const TCTL: u64 = 0x0400;
const TIPG: u64 = 0x0410;
const MTA: u64 = 0x5200;
const RAL: u64 = 0x5400;
const RAH: u64 = 0x5404;

// Dentro de cada cola.
const LENGTH: u64 = 0x08;
const SRRCTL: u64 = 0x0C;
const HEAD: u64 = 0x10;
const TAIL: u64 = 0x18;
const CONTROL: u64 = 0x28;
const ENABLE: u32 = 1 << 25;

const RECEIVERS: usize = 32;
const SENDERS: usize = 8;

struct Card {
    registers: Registers,
    advanced: bool,
    mac: [u8; 6],
    receive: Ring<RECEIVERS>,
    send: Ring<SENDERS>,
    /// Desplazamientos de las colas de recepción y envío.
    queues: (u64, u64),
    tsc_khz: u64,
    /// Un envío sin terminar impide reutilizar su búfer.
    stuck: bool,
}

/// El descriptor de recepción libre para el búfer en `address`.
fn empty(address: u64) -> [u32; 4] {
    [address as u32, (address >> 32) as u32, 0, 0]
}

impl Nic for Card {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        loop {
            let index = self.receive.next;
            let words = self.receive.get(index);
            // Hecho, fin de trama y longitud están en sitios distintos.
            let (status, length) = if self.advanced {
                (words[2], words[3] & 0xFFFF)
            } else {
                (words[3], words[2] & 0xFFFF)
            };
            if status & 1 == 0 {
                return None;
            }
            let length = (length as usize).min(BUFFER).min(frame.len());
            let whole = status & 2 != 0;
            if whole {
                frame[..length].copy_from_slice(self.receive.buffer(index, length));
            }
            let address = self.receive.buffers[index];
            self.receive.set(index, empty(address));
            self.registers.write32(self.queues.0 + TAIL, index as u32);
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
        self.send.buffer(index, frame.len()).copy_from_slice(frame);
        let address = self.send.buffers[index];
        let length = frame.len() as u32;
        let (command, extra) = if self.advanced {
            // Datos, extendido, fin, CRC y aviso al terminar.
            (length | 0x3 << 20 | 0xB << 24 | 1 << 29, length << 14)
        } else {
            // Fin, CRC y aviso al terminar.
            (length | 0xB << 24, 0)
        };
        let words = [address as u32, (address >> 32) as u32, command, extra];
        self.send.set(index, words);
        self.send.advance();
        self.registers
            .write32(self.queues.1 + TAIL, self.send.next as u32);
        let ring = &self.send;
        self.stuck = !card::settle(self.tsc_khz, 500, || ring.get(index)[3] & 1 != 0);
    }
}

fn open(platform: &mut Platform, device: pci::Device) -> Result<Card, &'static str> {
    let advanced = ADVANCED.contains(&device.id);
    let registers = Registers::open(platform, device, 0, 0x2_0000)?;
    let tsc_khz = platform.tsc_khz;
    // Reinicio completo, sin interrupciones antes y después.
    registers.write32(IMC, u32::MAX);
    registers.write32(RCTL, 0);
    registers.write32(TCTL, 0);
    registers.write32(CTRL, registers.read32(CTRL) | 1 << 26);
    card::settle(tsc_khz, 10, || false);
    card::settle(tsc_khz, 100, || registers.read32(CTRL) & 1 << 26 == 0);
    registers.write32(IMC, u32::MAX);
    // Levantar el enlace con negociación automática.
    registers.write32(CTRL, registers.read32(CTRL) | 1 << 6 | 1 << 5);
    for index in 0..128 {
        registers.write32(MTA + index * 4, 0);
    }

    let (low, high) = (registers.read32(RAL), registers.read32(RAH));
    let mut mac = [0; 6];
    mac[..4].copy_from_slice(&low.to_le_bytes());
    mac[4..].copy_from_slice(&(high as u16).to_le_bytes());
    if mac == [0; 6] || mac == [0xFF; 6] {
        return Err("sin dirección MAC");
    }

    let mut receive = Ring::new(platform)?;
    let send = Ring::new(platform)?;
    let queues = if advanced {
        (0xC000, 0xE000)
    } else {
        (0x2800, 0x3800)
    };
    for index in 0..RECEIVERS {
        let address = receive.buffers[index];
        receive.set(index, empty(address));
    }
    for (queue, base, entries) in [
        (queues.0, receive.base, RECEIVERS),
        (queues.1, send.base, SENDERS),
    ] {
        registers.write64(queue, base);
        registers.write32(queue + LENGTH, (entries * 16) as u32);
        registers.write32(queue + HEAD, 0);
        registers.write32(queue + TAIL, 0);
    }
    if advanced {
        // Búferes de 2 KiB y descriptores de un solo búfer.
        registers.write32(queues.0 + SRRCTL, 2 | 1 << 25);
        for queue in [queues.0, queues.1] {
            registers.write32(queue + CONTROL, registers.read32(queue + CONTROL) | ENABLE);
            card::settle(tsc_khz, 100, || {
                registers.read32(queue + CONTROL) & ENABLE != 0
            });
        }
    } else {
        registers.write32(TIPG, 0x0060_2008);
    }
    // Recibir lo propio y la difusión, sin el CRC.
    registers.write32(RCTL, 1 << 1 | 1 << 15 | 1 << 26);
    registers.write32(TCTL, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
    registers.write32(queues.0 + TAIL, (RECEIVERS - 1) as u32);
    if advanced && registers.read32(STATUS) & 2 == 0 {
        // Tras el reinicio, el chip físico 1 puede tener que negociar de nuevo:
        // orden de escritura de "negociar y reiniciar" en su registro 0.
        registers.write32(MDIC, 0x1200 | 1 << 21 | 1 << 26);
        card::settle(tsc_khz, 100, || registers.read32(MDIC) & 1 << 28 != 0);
    }
    card::link(tsc_khz, || registers.read32(STATUS) & 2 != 0);
    Ok(Card {
        registers,
        advanced,
        mac,
        receive,
        send,
        queues,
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
