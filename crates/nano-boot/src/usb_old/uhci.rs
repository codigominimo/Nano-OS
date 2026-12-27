//! UHCI (USB 1.1 de Intel y VIA): registros en puertos y lista de tramas.

use super::{Clock, copy_in, copy_out, keep, page, read, write};
use crate::cpu::{inw, outl, outw};
use crate::hardware::Ports;
use crate::modules::Platform;
use alloc::vec::Vec;
use nano_kernel::pci::{self, ConfigSpace};
use nano_kernel::usb::{self, Host, Speed, Target};

const COMMAND: u16 = 0x00;
const FRAMES: u16 = 0x08;
const PORTS: u16 = 0x10;
const END: u32 = 1;
const QUEUE: u32 = 2;
const DEPTH: u32 = 4;
const ACTIVE: u32 = 1 << 23;
const ERRORS: u32 = 0x76 << 16;

struct Interrupt {
    /// Cabeza de cola, descriptor y datos, en un mismo marco.
    at: u64,
    token: u32,
    control: u32,
}

struct Uhci {
    clock: Clock,
    /// Cola de control, sus descriptores y los datos.
    queue: u64,
    transfers: u64,
    data: u64,
    frames: u64,
    interrupts: Vec<Interrupt>,
    spare: Vec<u64>,
}

fn device_bits(target: &Target, endpoint: u8) -> u32 {
    u32::from(target.address) << 8 | u32::from(endpoint) << 15
}

/// Longitud máxima codificada como n-1; 0x7FF es «cero bytes».
fn length_bits(length: usize) -> u32 {
    (length.wrapping_sub(1) as u32 & 0x7FF) << 21
}

fn status(target: &Target) -> u32 {
    let low = u32::from(target.speed == Speed::Low) << 26;
    ACTIVE | 3 << 27 | low
}

impl Host for Uhci {
    fn control(&mut self, target: &Target, setup: [u8; 8], data: &mut [u8]) -> bool {
        let packet = usize::from(target.packet);
        // Un marco para los descriptores y otro para los datos.
        if data.len() > 4000 || data.len() / packet > 200 {
            return false;
        }
        let input = setup[0] & 0x80 != 0;
        copy_in(self.data, &setup);
        if !input {
            copy_in(self.data + 8, data);
        }
        let mut tokens = alloc::vec![(0x2D | length_bits(8), self.data)];
        let mut toggle = 1;
        for (index, chunk) in data.chunks(packet).enumerate() {
            let pid = if input { 0x69 } else { 0xE1 };
            let at = self.data + 8 + (index * packet) as u64;
            tokens.push((pid | length_bits(chunk.len()) | toggle << 19, at));
            toggle ^= 1;
        }
        // El estado va en sentido contrario, siempre con DATA1.
        let pid = if input && !data.is_empty() {
            0xE1
        } else {
            0x69
        };
        tokens.push((pid | length_bits(0) | 1 << 19, 0));
        let count = tokens.len();
        for (index, (token, buffer)) in tokens.into_iter().enumerate() {
            let at = self.transfers + index as u64 * 16;
            let next = if index + 1 == count {
                END
            } else {
                (at + 16) as u32 | DEPTH
            };
            write(at, next);
            write(at + 4, status(target));
            write(at + 8, token | device_bits(target, 0));
            write(at + 12, buffer as u32);
        }
        write(self.queue + 4, self.transfers as u32);
        let transfers = self.transfers;
        let state = |index: usize| read(transfers + index as u64 * 16 + 4);
        let finished = self.clock.until(500, || {
            state(count - 1) & ACTIVE == 0
                || (0..count).any(|i| state(i) & (ACTIVE | 1 << 22) == 1 << 22)
        });
        write(self.queue + 4, END);
        let good = finished && (0..count).all(|i| state(i) & (ACTIVE | ERRORS) == 0);
        if good && input {
            copy_out(self.data + 8, data);
        }
        self.clock.delay(2);
        good
    }

    fn interrupt(&mut self, target: &Target, endpoint: u8, packet: u16) -> Option<usize> {
        let at = self.spare.pop()?;
        let token = 0x69 | length_bits(usize::from(packet)) | device_bits(target, endpoint);
        let control = status(target);
        let transfer = at + 16;
        write(transfer, END);
        write(transfer + 4, control);
        write(transfer + 8, token);
        write(transfer + 12, (at + 64) as u32);
        // Se antepone a la cadena que recorre cada trama.
        write(at, read(self.frames));
        write(at + 4, transfer as u32);
        for frame in 0..1024 {
            write(self.frames + frame * 4, at as u32 | QUEUE);
        }
        self.interrupts.push(Interrupt { at, token, control });
        Some(self.interrupts.len() - 1)
    }

    fn poll(&mut self, id: usize, out: &mut [u8]) -> Option<usize> {
        let interrupt = self.interrupts.get_mut(id)?;
        let transfer = interrupt.at + 16;
        let state = read(transfer + 4);
        if state & ACTIVE != 0 {
            return None;
        }
        let length = (state.wrapping_add(1) & 0x7FF) as usize;
        let good = state & ERRORS == 0 && length <= out.len();
        if good {
            copy_out(interrupt.at + 64, &mut out[..length]);
            interrupt.token ^= 1 << 19;
        }
        write(transfer + 4, interrupt.control);
        write(transfer + 8, interrupt.token);
        write(interrupt.at + 4, transfer as u32);
        good.then_some(length)
    }

    fn delay(&mut self, ms: u64) {
        self.clock.delay(ms);
    }
}

pub fn open(platform: &mut Platform, device: pci::Device) -> Option<()> {
    let clock = Clock(platform.tsc_khz.max(1));
    let (bus, slot, function) = (device.bus, device.device, device.function);
    let bar = Ports.read(bus, slot, function, 0x20);
    (bar & 1 != 0).then_some(())?;
    let base = (bar & 0xFFE0) as u16;
    let command = Ports.read(bus, slot, function, 4) & 0xFFFF;
    Ports.write(bus, slot, function, 4, command | 0b101);
    // El firmware suelta el teclado heredado.
    Ports.write(bus, slot, function, 0xC0, 0x8F00);
    Ports.write(bus, slot, function, 0xC0, 0x2000);

    outw(base + COMMAND, 4);
    clock.delay(20);
    outw(base + COMMAND, 0);
    clock.delay(10);

    let (frames, queue) = (page(platform)?, page(platform)?);
    let mut host = Uhci {
        clock,
        queue,
        transfers: page(platform)?,
        data: page(platform)?,
        frames,
        interrupts: Vec::new(),
        spare: (0..8).filter_map(|_| page(platform)).collect(),
    };
    write(queue, END);
    write(queue + 4, END);
    for frame in 0..1024 {
        write(frames + frame * 4, queue as u32 | QUEUE);
    }
    outl(base + FRAMES, frames as u32);
    outw(base + 2, 0x3F);
    outw(base + 4, 0);
    // En marcha, con paquetes de 64 bytes.
    outw(base + COMMAND, 0x81);

    let mut inputs = Vec::new();
    let mut next = 1;
    for port in 0..2_u16 {
        let register = base + PORTS + port * 2;
        clock.delay(100);
        if inw(register) & 1 == 0 {
            continue;
        }
        outw(register, 1 << 9);
        clock.delay(50);
        outw(register, 0);
        clock.delay(1);
        // Habilitar, borrando de paso los avisos de cambio.
        for _ in 0..10 {
            outw(register, inw(register) | 0b1110);
            clock.delay(10);
            if inw(register) & 4 != 0 {
                break;
            }
        }
        let state = inw(register);
        if state & 4 == 0 {
            continue;
        }
        let speed = if state & 1 << 8 != 0 {
            Speed::Low
        } else {
            Speed::Full
        };
        let _ = usb::attach(&mut host, speed, None, &mut next, 0, &mut inputs);
    }
    keep("uhci", host, inputs);
    Some(())
}
