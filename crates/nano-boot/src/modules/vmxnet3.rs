//! El controlador enlazado en el kernel; el código está en `nano-driver`.

use super::Platform;
use alloc::boxed::Box;
use nano_driver::vmxnet3::{self, HARDWARE};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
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
    hardware: HARDWARE,
    classes: &[],
    ram_kib: 288,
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
        for &device in devices {
            let mut card = vmxnet3::open(platform, device)?;
            card.interrupts(|state, handler| crate::irq::attach(platform, device, state, handler));
            platform.nics.push(Box::new(card));
        }
        Ok(())
    }
}
