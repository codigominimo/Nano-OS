//! `virtio-input`: teclado, ratón y tableta de máquinas virtuales. Sus códigos
//! son los de Linux, que en las teclas normales coinciden con los de PS/2.

use super::Platform;
use crate::Exclusive;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use nano_abi::input::Event;
use nano_driver::virtio_input::Device;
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

static DEVICES: Exclusive<Vec<Device>> = Exclusive(UnsafeCell::new(Vec::new()));

/// Recoge lo que hayan enviado los dispositivos.
pub fn poll(mut event: impl FnMut(Event)) {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    for device in unsafe { &mut *DEVICES.0.get() } {
        device.poll(&mut event);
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
            let device = Device::open(platform, found)?;
            // SAFETY: nadie sondea durante el arranque.
            unsafe { &mut *DEVICES.0.get() }.push(device);
        }
        Ok(())
    }
}
