//! OHCI (USB 1.1 de AMD, NEC y otros): registros mapeados y HCCA.

use super::{Clock, copy_in, copy_out, keep, page, read, write};
use crate::modules::Platform;
use alloc::vec::Vec;
use nano_driver::disk::memory_bar;
use nano_kernel::pci;
use nano_kernel::usb::{self, Host, Speed, Target};

const CONTROL: u64 = 0x04;
const COMMAND: u64 = 0x08;
const HCCA: u64 = 0x18;
const CONTROL_HEAD: u64 = 0x20;
const FRAME_INTERVAL: u64 = 0x34;
const PERIODIC_START: u64 = 0x40;
const ROOT_A: u64 = 0x48;
const ROOT_STATUS: u64 = 0x50;
const PORTS: u64 = 0x54;
/// Sin código de condición todavía.
const PENDING: u32 = 0xF << 28;

struct Interrupt {
    /// Punto, dos descriptores y datos, en un mismo marco.
    at: u64,
    /// Cuál de los dos descriptores está encolado.
    current: u64,
    packet: u16,
}

struct Ohci {
    clock: Clock,
    registers: u64,
    hcca: u64,
    control: u64,
    data: u64,
    interrupts: Vec<Interrupt>,
    spare: Vec<u64>,
}

fn endpoint(target: &Target, number: u8, packet: u16) -> u32 {
    u32::from(target.address)
        | u32::from(number) << 7
        | u32::from(target.speed == Speed::Low) << 13
        | u32::from(packet) << 16
}

/// Un descriptor de transferencia; `length` 0 no lleva datos.
fn transfer(at: u64, flags: u32, buffer: u64, length: usize, next: u64) {
    write(at, flags | PENDING);
    write(at + 4, if length == 0 { 0 } else { buffer as u32 });
    write(at + 8, next as u32);
    let last = if length == 0 {
        0
    } else {
        buffer as u32 + length as u32 - 1
    };
    write(at + 12, last);
}

impl Host for Ohci {
    fn control(&mut self, target: &Target, setup: [u8; 8], data: &mut [u8]) -> bool {
        if data.len() > 4000 {
            return false;
        }
        let input = setup[0] & 0x80 != 0;
        copy_in(self.data, &setup);
        if !input {
            copy_in(self.data + 8, data);
        }
        // En el marco: el punto, tres descriptores y el final de la cola.
        let at = |index: u64| self.control + 16 * index;
        // SETUP con DATA0.
        let status_at = if data.is_empty() { at(2) } else { at(3) };
        transfer(at(1), 2 << 24 | 7 << 21, self.data, 8, at(2));
        if !data.is_empty() {
            let way = if input { 2 } else { 1 };
            // Datos con DATA1; puede llegar menos de lo pedido.
            let flags = 1 << 18 | way << 19 | 3 << 24 | 7 << 21;
            transfer(at(2), flags, self.data + 8, data.len(), at(3));
        }
        let way = if input && !data.is_empty() { 1 } else { 2 };
        transfer(status_at, way << 19 | 3 << 24 | 7 << 21, 0, 0, at(4));
        let ed = at(0);
        write(ed, endpoint(target, 0, target.packet));
        write(ed + 4, at(4) as u32);
        write(ed + 8, at(1) as u32);
        write(ed + 12, 0);
        write(self.registers + CONTROL_HEAD, ed as u32);
        write(self.registers + CONTROL_HEAD + 4, 0);
        write(self.registers + COMMAND, 2);
        let finished = self.clock.until(500, || {
            let head = read(ed + 8);
            head & 1 != 0 || head & !0xF == at(4) as u32
        });
        let halted = read(ed + 8) & 1 != 0;
        // Fuera de la lista antes de reutilizarlo.
        write(ed, read(ed) | 1 << 14);
        self.clock.delay(2);
        write(self.registers + CONTROL_HEAD, 0);
        let good = finished && !halted && read(status_at) >> 28 == 0;
        if good && input {
            copy_out(self.data + 8, data);
        }
        good
    }

    fn interrupt(&mut self, target: &Target, number: u8, packet: u16) -> Option<usize> {
        let at = self.spare.pop()?;
        let (first, second) = (at + 16, at + 32);
        // IN; el bit de alternancia lo lleva el punto.
        transfer(
            first,
            1 << 18 | 2 << 19,
            at + 64,
            usize::from(packet),
            second,
        );
        write(at, endpoint(target, number, packet));
        write(at + 4, second as u32);
        write(at + 8, first as u32);
        write(at + 12, read(self.hcca));
        for slot in 0..32 {
            write(self.hcca + slot * 4, at as u32);
        }
        self.interrupts.push(Interrupt {
            at,
            current: first,
            packet,
        });
        Some(self.interrupts.len() - 1)
    }

    fn poll(&mut self, id: usize, out: &mut [u8]) -> Option<usize> {
        let interrupt = self.interrupts.get_mut(id)?;
        let at = interrupt.at;
        let head = read(at + 8);
        let tail = read(at + 4);
        if head & !0xF != tail && head & 1 == 0 {
            return None;
        }
        let done = interrupt.current;
        let buffer = (at + 64) as u32;
        let next = read(done + 4);
        let length = if next == 0 {
            usize::from(interrupt.packet)
        } else {
            next.wrapping_sub(buffer) as usize
        };
        let good = read(done) >> 28 == 0 && length <= out.len();
        if good {
            copy_out(at + 64, &mut out[..length]);
        }
        // El otro descriptor pasa a ser el encolado; este, el final.
        let queued = tail as u64;
        transfer(
            queued,
            1 << 18 | 2 << 19,
            at + 64,
            usize::from(interrupt.packet),
            done,
        );
        interrupt.current = queued;
        write(at + 8, queued as u32 | head & 2);
        write(at + 4, done as u32);
        good.then_some(length)
    }

    fn delay(&mut self, ms: u64) {
        self.clock.delay(ms);
    }
}

pub fn open(platform: &mut Platform, device: pci::Device) -> Option<()> {
    let clock = Clock(platform.tsc_khz.max(1));
    let registers = memory_bar(platform, device, 0)?;
    platform.map_mmio(registers, 0x1000).ok()?;
    // Si lo tiene el firmware (SMM), se le pide.
    if read(registers + CONTROL) & 1 << 8 != 0 {
        write(registers + COMMAND, 1 << 3);
        clock.until(1000, || read(registers + CONTROL) & 1 << 8 == 0);
    }
    let interval = read(registers + FRAME_INTERVAL) & 0x3FFF;
    write(registers + COMMAND, 1);
    clock
        .until(10, || read(registers + COMMAND) & 1 == 0)
        .then_some(())?;
    let largest = interval.saturating_sub(210) * 6 / 7;
    write(
        registers + FRAME_INTERVAL,
        1 << 31 | largest << 16 | interval,
    );
    write(registers + PERIODIC_START, interval * 9 / 10);

    let mut host = Ohci {
        clock,
        registers,
        hcca: page(platform)?,
        control: page(platform)?,
        data: page(platform)?,
        interrupts: Vec::new(),
        spare: (0..8).filter_map(|_| page(platform)).collect(),
    };
    write(registers + HCCA, host.hcca as u32);
    write(registers + CONTROL_HEAD, 0);
    // Operativo, con las listas periódica y de control.
    write(registers + CONTROL, 2 << 6 | 1 << 2 | 1 << 4);
    let ports = u64::from(read(registers + ROOT_A) & 0xFF).min(15);
    write(registers + ROOT_STATUS, 1 << 16);
    clock.delay(100);

    let mut inputs = Vec::new();
    let mut next = 1;
    for port in 0..ports {
        let register = registers + PORTS + port * 4;
        write(register, 1 << 8);
        clock.delay(20);
        if read(register) & 1 == 0 {
            continue;
        }
        write(register, 1 << 4);
        clock.until(100, || read(register) & 1 << 20 != 0);
        write(register, 1 << 20);
        clock.delay(10);
        let state = read(register);
        if state & 2 == 0 {
            continue;
        }
        let speed = if state & 1 << 9 != 0 {
            Speed::Low
        } else {
            Speed::Full
        };
        let _ = usb::attach(&mut host, speed, None, &mut next, 0, &mut inputs);
    }
    keep("ohci", host, inputs);
    Some(())
}
