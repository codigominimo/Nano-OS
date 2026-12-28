//! Teclados y ratones en controladores USB anteriores a xHCI, por sondeo.

mod ehci;
mod ohci;
mod uhci;

use crate::modules::Platform;
use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use nano_abi::input::Event;
use nano_kernel::input::Hid;
use nano_kernel::pci;
use nano_kernel::usb::{Host, Input, Kind};

/// Un marco a cero por debajo de 4 GiB, que es lo que alcanzan estos.
fn page(platform: &mut Platform) -> Option<u64> {
    let frame = platform.frames.alloc().filter(|&f| f < 1 << 32)?;
    // SAFETY: marco libre recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, 4096) };
    Some(frame)
}

fn read(at: u64) -> u32 {
    // SAFETY: registro mapeado o marco propio del controlador.
    unsafe { read_volatile(at as *const u32) }
}

fn write(at: u64, value: u32) {
    // SAFETY: como en `read`.
    unsafe { write_volatile(at as *mut u32, value) }
}

fn copy_out(at: u64, data: &mut [u8]) {
    for (index, byte) in data.iter_mut().enumerate() {
        // SAFETY: dentro de un marco propio; los llamadores acotan la longitud.
        *byte = unsafe { read_volatile((at + index as u64) as *const u8) };
    }
}

fn copy_in(at: u64, data: &[u8]) {
    for (index, &byte) in data.iter().enumerate() {
        // SAFETY: como en `copy_out`.
        unsafe { write_volatile((at + index as u64) as *mut u8, byte) };
    }
}

#[derive(Clone, Copy)]
struct Clock(u64);

impl Clock {
    fn now() -> u64 {
        // SAFETY: instrucción siempre disponible en x86-64.
        unsafe { core::arch::x86_64::_rdtsc() }
    }

    fn delay(self, ms: u64) {
        let end = Self::now() + self.0 * ms;
        while Self::now() < end {
            core::hint::spin_loop();
        }
    }

    fn until(self, ms: u64, mut ready: impl FnMut() -> bool) -> bool {
        let end = Self::now() + self.0 * ms;
        while !ready() {
            if Self::now() > end {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    }
}

trait Controller {
    fn poll(&mut self, event: &mut dyn FnMut(Event));
}

struct Active<H: Host> {
    host: H,
    inputs: Vec<(Input, Hid)>,
}

impl<H: Host> Controller for Active<H> {
    fn poll(&mut self, event: &mut dyn FnMut(Event)) {
        let mut report = [0; 64];
        for (input, hid) in &mut self.inputs {
            let Some(length) = self.host.poll(input.id, &mut report) else {
                continue;
            };
            let report = &report[..length.min(64)];
            match &input.kind {
                Kind::Keyboard => hid.keyboard(report, &mut *event),
                Kind::Mouse => {
                    if let Some(moved) = Hid::mouse(report) {
                        event(moved);
                    }
                }
                Kind::Report(keys) => {
                    if let Some(boot) = keys.boot(report) {
                        hid.keyboard(&boot, &mut *event);
                    }
                }
                Kind::Tablet(tablet) => {
                    if let Some(at) = tablet.event(report) {
                        event(at);
                    }
                }
            }
        }
    }
}

struct Exclusive(UnsafeCell<Vec<Box<dyn Controller>>>);
// SAFETY: un solo procesador y sin interrupciones que entren aquí.
unsafe impl Sync for Exclusive {}
static CONTROLLERS: Exclusive = Exclusive(UnsafeCell::new(Vec::new()));

fn keep<H: Host + 'static>(name: &str, host: H, inputs: Vec<Input>) {
    for input in &inputs {
        let kind = match input.kind {
            Kind::Keyboard | Kind::Report(_) => "keyboard",
            Kind::Mouse => "mouse",
            Kind::Tablet(_) => "tablet",
        };
        let _ = writeln!(Serial, "NANO {name}.hid={kind}");
    }
    let inputs = inputs.into_iter().map(|i| (i, Hid::default())).collect();
    // SAFETY: ver `Exclusive`.
    unsafe { (*CONTROLLERS.0.get()).push(Box::new(Active { host, inputs })) };
}

pub fn start(platform: &mut Platform, devices: &[pci::Device]) {
    // EHCI primero: cede a sus compañeros lo que no es de alta velocidad.
    for interface in [0x20, 0x00, 0x10] {
        for &device in devices {
            if (device.class, device.subclass, device.interface) != (0x0C, 0x03, interface) {
                continue;
            }
            let (name, done) = match interface {
                0x20 => ("ehci", ehci::open(platform, device)),
                0x00 => ("uhci", uhci::open(platform, device)),
                _ => ("ohci", ohci::open(platform, device)),
            };
            if done.is_some() {
                nano_kernel::device::claimed(device, name);
            } else {
                let _ = writeln!(Serial, "NANO {name}=failed");
            }
        }
    }
}

pub fn poll(mut event: impl FnMut(Event)) {
    // SAFETY: ver `Exclusive`.
    for controller in unsafe { &mut *CONTROLLERS.0.get() } {
        controller.poll(&mut event);
    }
}
