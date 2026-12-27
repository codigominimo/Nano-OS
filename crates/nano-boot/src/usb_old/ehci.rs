//! EHCI (USB 2.0): lista asíncrona para el control y periódica para los
//! informes, con transacciones partidas tras un concentrador.

use super::{Clock, copy_in, copy_out, keep, page, read, write};
use crate::hardware::Ports;
use crate::modules::Platform;
use alloc::vec::Vec;
use nano_driver::disk::memory_bar;
use nano_kernel::pci::{self, ConfigSpace};
use nano_kernel::usb::{self, Host, Speed, Target};

const COMMAND: u64 = 0x00;
const STATUS: u64 = 0x04;
const SEGMENT: u64 = 0x10;
const PERIODIC: u64 = 0x14;
const ASYNC: u64 = 0x18;
const CONFIGURED: u64 = 0x40;
const PORTS: u64 = 0x44;
const END: u32 = 1;
const QUEUE: u32 = 2;
const ACTIVE: u32 = 1 << 7;
const HALTED: u32 = 1 << 6;
/// Avisos que se borran escribiendo un uno.
const CHANGES: u32 = 0b10_1010;

struct Interrupt {
    /// Cabeza de cola, descriptor y datos, en un mismo marco.
    at: u64,
    packet: u16,
}

struct Ehci {
    clock: Clock,
    registers: u64,
    /// Cabeza de la lista asíncrona y cola de control.
    head: u64,
    queue: u64,
    transfers: u64,
    data: u64,
    frames: u64,
    interrupts: Vec<Interrupt>,
    spare: Vec<u64>,
}

/// Palabras 1 y 2 de una cabeza de cola.
fn describe(target: &Target, endpoint: u8, packet: u16, control: bool) -> (u32, u32) {
    let speed = match target.speed {
        Speed::Full => 0,
        Speed::Low => 1,
        Speed::High => 2,
    };
    let mut first = u32::from(target.address)
        | u32::from(endpoint) << 8
        | speed << 12
        | u32::from(packet) << 16;
    let mut second = 1 << 30;
    if control {
        // La alternancia la pone cada descriptor.
        first |= 1 << 14;
        if target.speed != Speed::High {
            first |= 1 << 27;
        }
    }
    if let Some((hub, port)) = target.translator {
        second |= u32::from(hub) << 16 | u32::from(port) << 23;
    }
    (first, second)
}

/// Un descriptor de transferencia sobre un único marco de datos.
fn transfer(at: u64, next: u32, token: u32, buffer: u64) {
    write(at, next);
    write(at + 4, END);
    write(at + 8, token);
    write(at + 12, buffer as u32);
    for high in 4..13 {
        write(at + high * 4, 0);
    }
}

impl Ehci {
    fn schedule(&self, enable: bool) -> bool {
        let command = read(self.registers + COMMAND);
        let wanted = if enable {
            command | 1 << 5
        } else {
            command & !(1 << 5)
        };
        write(self.registers + COMMAND, wanted);
        self.clock.until(100, || {
            (read(self.registers + STATUS) & 1 << 15 != 0) == enable
        })
    }
}

impl Host for Ehci {
    fn control(&mut self, target: &Target, setup: [u8; 8], data: &mut [u8]) -> bool {
        if data.len() > 4000 {
            return false;
        }
        let input = setup[0] & 0x80 != 0;
        copy_in(self.data, &setup);
        if !input {
            copy_in(self.data + 8, data);
        }
        if !self.schedule(false) {
            return false;
        }
        let at = |index: u64| self.transfers + 64 * index;
        let common = ACTIVE | 3 << 10;
        let status_at = at(2);
        let second = if data.is_empty() { at(2) } else { at(1) };
        // SETUP, datos con DATA1 y estado en sentido contrario.
        transfer(at(0), second as u32, common | 2 << 8 | 8 << 16, self.data);
        if !data.is_empty() {
            let token = common | u32::from(input) << 8 | (data.len() as u32) << 16 | 1 << 31;
            transfer(at(1), at(2) as u32, token, self.data + 8);
        }
        let way = u32::from(!input || data.is_empty());
        transfer(status_at, END, common | way << 8 | 1 << 31, self.data);
        let (first, caps) = describe(target, 0, target.packet, true);
        write(self.queue + 4, first);
        write(self.queue + 8, caps);
        write(self.queue + 12, 0);
        write(self.queue + 16, at(0) as u32);
        write(self.queue + 20, END);
        write(self.queue + 24, 0);
        if !self.schedule(true) {
            return false;
        }
        let finished = self.clock.until(500, || {
            read(status_at + 8) & ACTIVE == 0 || read(self.queue + 24) & HALTED != 0
        });
        let good = finished
            && read(self.queue + 24) & HALTED == 0
            && read(status_at + 8) & (ACTIVE | HALTED) == 0;
        self.schedule(false);
        if good && input {
            copy_out(self.data + 8, data);
        }
        good
    }

    fn interrupt(&mut self, target: &Target, endpoint: u8, packet: u16) -> Option<usize> {
        let at = self.spare.pop()?;
        let (first, mut caps) = describe(target, endpoint, packet, false);
        // Microtrama de inicio y, si es partida, las de recogida.
        caps |= 0x01;
        if target.translator.is_some() {
            caps |= 0x1C << 8;
        }
        let descriptor = at + 128;
        transfer(
            descriptor,
            END,
            ACTIVE | 3 << 10 | 1 << 8 | u32::from(packet) << 16,
            at + 256,
        );
        write(at, read(self.frames));
        write(at + 4, first);
        write(at + 8, caps);
        write(at + 16, descriptor as u32);
        write(at + 20, END);
        write(at + 24, 0);
        for frame in 0..1024 {
            write(self.frames + frame * 4, at as u32 | QUEUE);
        }
        self.interrupts.push(Interrupt { at, packet });
        Some(self.interrupts.len() - 1)
    }

    fn poll(&mut self, id: usize, out: &mut [u8]) -> Option<usize> {
        let interrupt = self.interrupts.get(id)?;
        let at = interrupt.at;
        let descriptor = at + 128;
        let state = read(descriptor + 8);
        if state & ACTIVE != 0 {
            return None;
        }
        let left = (state >> 16 & 0x7FFF) as usize;
        let length = usize::from(interrupt.packet).saturating_sub(left);
        let good = state & HALTED == 0 && length <= out.len();
        if good {
            copy_out(at + 256, &mut out[..length]);
        }
        let token = ACTIVE | 3 << 10 | 1 << 8 | u32::from(interrupt.packet) << 16;
        transfer(descriptor, END, token, at + 256);
        // La alternancia se queda en la cola; lo demás se borra.
        write(at + 24, read(at + 24) & 1 << 31);
        write(at + 16, descriptor as u32);
        good.then_some(length)
    }

    fn delay(&mut self, ms: u64) {
        self.clock.delay(ms);
    }
}

/// Pide el controlador al firmware.
fn take_over(device: pci::Device, capabilities: u32, clock: Clock) {
    let (bus, slot, function) = (device.bus, device.device, device.function);
    let at = (capabilities >> 8 & 0xFF) as u8;
    if at < 0x40 {
        return;
    }
    let header = Ports.read(bus, slot, function, at);
    if header & 0xFF == 1 {
        Ports.write(bus, slot, function, at, header | 1 << 24);
        clock.until(1000, || Ports.read(bus, slot, function, at) & 1 << 16 == 0);
        // Sin interrupciones de gestión del sistema.
        Ports.write(bus, slot, function, at + 4, 0);
    }
}

pub fn open(platform: &mut Platform, device: pci::Device) -> Option<()> {
    let clock = Clock(platform.tsc_khz.max(1));
    let base = memory_bar(platform, device, 0)?;
    platform.map_mmio(base, 0x1000).ok()?;
    let registers = base + u64::from(read(base) & 0xFF);
    let ports = u64::from(read(base + 4) & 0xF);
    take_over(device, read(base + 8), clock);

    write(registers + COMMAND, read(registers + COMMAND) & !1);
    clock.until(100, || read(registers + STATUS) & 1 << 12 != 0);
    write(registers + COMMAND, 2);
    clock
        .until(500, || read(registers + COMMAND) & 2 == 0)
        .then_some(())?;

    let mut host = Ehci {
        clock,
        registers,
        head: page(platform)?,
        queue: page(platform)?,
        transfers: page(platform)?,
        data: page(platform)?,
        frames: page(platform)?,
        interrupts: Vec::new(),
        spare: (0..8).filter_map(|_| page(platform)).collect(),
    };
    for frame in 0..1024 {
        write(host.frames + frame * 4, END);
    }
    // La cabeza y la cola de control forman el anillo.
    write(host.head, host.queue as u32 | QUEUE);
    write(host.head + 4, 1 << 15);
    write(host.head + 16, END);
    write(host.head + 24, HALTED);
    write(host.queue, host.head as u32 | QUEUE);
    write(host.queue + 16, END);
    write(registers + SEGMENT, 0);
    write(registers + PERIODIC, host.frames as u32);
    write(registers + ASYNC, host.head as u32);
    // En marcha, con la lista periódica.
    write(registers + COMMAND, 8 << 16 | 1 << 4 | 1);
    write(registers + CONFIGURED, 1);
    clock.delay(10);

    let mut inputs = Vec::new();
    let mut next = 1;
    for port in 0..ports {
        let register = registers + PORTS + port * 4;
        write(register, read(register) & !CHANGES | 1 << 12);
        clock.delay(100);
        let state = read(register);
        if state & 1 == 0 {
            continue;
        }
        // Línea en estado K: baja velocidad, para el controlador compañero.
        if state >> 10 & 3 == 1 {
            write(register, state & !CHANGES | 1 << 13);
            continue;
        }
        write(register, state & !CHANGES & !4 | 1 << 8);
        clock.delay(50);
        write(register, read(register) & !CHANGES & !(1 << 8));
        clock.until(20, || read(register) & 1 << 8 == 0);
        clock.delay(10);
        let state = read(register);
        if state & 4 == 0 {
            // No es de alta velocidad.
            write(register, state & !CHANGES | 1 << 13);
            continue;
        }
        let _ = usb::attach(&mut host, Speed::High, None, &mut next, 0, &mut inputs);
    }
    keep("ehci", host, inputs);
    Some(())
}
