//! `virtio-input`: teclado, ratón y tableta de máquinas virtuales. Sus códigos
//! son los de Linux, que en las teclas normales coinciden con los de PS/2.

use super::Platform;
use crate::Exclusive;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use nano_abi::input::Event;
use nano_driver::virtio::{self, DEVICE_WRITES, Queue};
use nano_kernel::input::Decoder;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const INPUT: Capability = Capability {
    name: "input",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-input",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[INPUT],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    hardware: &[(0x1AF4, 0x1052)],
    classes: &[],
    ram_kib: 32,
};

/// Eventos en vuelo, de ocho bytes cada uno.
const SLOTS: u16 = 8;
const EVENT: u32 = 8;

const SYNC: u16 = 0;
const KEY: u16 = 1;
const RELATIVE: u16 = 2;
const ABSOLUTE: u16 = 3;

struct Device {
    queue: Queue,
    decoder: Decoder,
    /// Lo acumulado hasta el evento de sincronía.
    moved: (i32, i32),
    at: (u16, u16),
    buttons: u8,
    absolute: bool,
    changed: bool,
}

static DEVICES: Exclusive<Vec<Device>> = Exclusive(UnsafeCell::new(Vec::new()));

impl Device {
    fn apply(&mut self, kind: u16, code: u16, value: u32, event: &mut impl FnMut(Event)) {
        match kind {
            KEY => {
                if let Some(button) = code.checked_sub(0x110).filter(|&b| b < 3) {
                    let bit = 1 << button;
                    self.buttons = self.buttons & !bit | if value != 0 { bit } else { 0 };
                    self.changed = true;
                    return;
                }
                let released = if value == 0 { 0x80 } else { 0 };
                // AltGr es en PS/2 una tecla extendida.
                let (prefix, scan) = match code {
                    100 => (Some(0xE0), 0x38),
                    code if code < 0x80 => (None, code as u8),
                    _ => return,
                };
                if let Some(prefix) = prefix {
                    self.decoder.keyboard(prefix);
                }
                if let Some(key) = self.decoder.keyboard(scan | released) {
                    event(key);
                }
            }
            RELATIVE if code < 2 => {
                let delta = value as i32;
                if code == 0 {
                    self.moved.0 += delta;
                } else {
                    self.moved.1 += delta;
                }
                self.changed = true;
            }
            ABSOLUTE if code < 2 => {
                // El eje va de 0 a 32767, como en el evento del sistema.
                let value = value.min(0x7FFF) as u16;
                if code == 0 {
                    self.at.0 = value;
                } else {
                    self.at.1 = value;
                }
                (self.absolute, self.changed) = (true, true);
            }
            SYNC if core::mem::take(&mut self.changed) => {
                let buttons = self.buttons;
                let limit = |v: i32| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
                let (dx, dy) = core::mem::take(&mut self.moved);
                event(if self.absolute {
                    let (x, y) = self.at;
                    Event::Pointer { x, y, buttons }
                } else {
                    Event::Mouse {
                        dx: limit(dx),
                        dy: limit(dy),
                        buttons,
                    }
                });
            }
            _ => {}
        }
    }
}

/// Recoge lo que hayan enviado los dispositivos.
pub fn poll(mut event: impl FnMut(Event)) {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    for device in unsafe { &mut *DEVICES.0.get() } {
        // Como mucho una vuelta: un dispositivo locuaz no retiene al kernel.
        for _ in 0..4 * SLOTS {
            let Some((slot, _)) = device.queue.pop() else {
                break;
            };
            let address = device.queue.buffer_address() + u64::from(slot) * u64::from(EVENT);
            // SAFETY: hueco propio que el dispositivo acaba de devolver.
            let words = unsafe { core::ptr::read_volatile(address as *const [u16; 4]) };
            let value = u32::from(words[2]) | u32::from(words[3]) << 16;
            device.apply(words[0], words[1], value, &mut event);
            device.queue.publish(slot);
        }
    }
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
        for &found in devices {
            let mut device = virtio::Device::open(platform, found, 0)?;
            let mut queue = device.queue(platform, 0)?;
            device.start();
            for slot in 0..SLOTS {
                let address = queue.buffer_address() + u64::from(slot) * u64::from(EVENT);
                queue.describe(slot, address, EVENT, DEVICE_WRITES);
                queue.publish(slot);
            }
            // SAFETY: nadie sondea durante el arranque.
            unsafe { &mut *DEVICES.0.get() }.push(Device {
                queue,
                decoder: Decoder::default(),
                moved: (0, 0),
                at: (0, 0),
                buttons: 0,
                absolute: false,
                changed: false,
            });
        }
        Ok(())
    }
}
