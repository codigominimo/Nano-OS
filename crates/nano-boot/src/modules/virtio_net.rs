//! Controlador virtio-net (interfaz moderna) por sondeo, sin interrupciones.

use super::Platform;
use alloc::boxed::Box;
use nano_driver::virtio_net;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const NETWORK: Capability = Capability {
    name: "network",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-net",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[NETWORK],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    // Transicional y moderno.
    hardware: &[(0x1AF4, 0x1000), (0x1AF4, 0x1041)],
    classes: &[],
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
        for &device in devices {
            let mut card = virtio_net::open(platform, device)?;
            card.interrupts(platform, device, |platform, state, handler| {
                crate::irq::attach(platform, device, state, handler)
            });
            platform.nics.push(Box::new(card));
        }
        Ok(())
    }
}
