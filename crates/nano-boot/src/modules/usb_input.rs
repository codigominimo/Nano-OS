//! El controlador xHCI enlazado en el kernel; el código está en `nano-driver`.

use super::Platform;
use alloc::boxed::Box;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

pub use nano_driver::xhci::{bulk, notes, poll, storage};

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

const INPUT: Capability = Capability {
    name: "input",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "usb-input",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[INPUT, NETWORK],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &[],
    classes: &[(0x0C, 0x03, 0x30)],
    ram_kib: 128,
};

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
        nano_driver::xhci::on_print(|text| {
            let _ = core::fmt::Write::write_str(&mut crate::serial::Serial, text);
        });
        for &device in devices {
            nano_driver::xhci::start(platform, device)?;
            if let Some(state) = nano_driver::virtio::Bus::page(platform) {
                let register =
                    |state, handler| crate::irq::attach(platform, device, state, handler);
                nano_driver::xhci::interrupts(state, register, crate::timer::wait);
            }
        }
        platform.nics.extend(nano_driver::xhci::cards());
        Ok(())
    }
}
