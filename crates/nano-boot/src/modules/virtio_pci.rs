//! El transporte virtio (en `nano-driver`, para compartirlo con los
//! controladores cargables) como módulo del kernel.

use super::Platform;
use crate::hardware::Ports;
use alloc::boxed::Box;
use nano_driver::virtio::Bus;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

pub const TRANSPORT: Capability = Capability {
    name: "virtio-transport",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-pci",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Core,
    activation: Activation::OnDependency,
    provides: &[TRANSPORT],
    requires: &[],
    depends: &[],
    conflicts: &[],
    hardware: &[],
    classes: &[],
    ram_kib: 0,
};

impl pci::ConfigSpace for Platform<'_> {
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
        Ports.read(bus, device, function, offset)
    }
}

impl Bus for Platform<'_> {
    fn config_write(&mut self, device: pci::Device, offset: u8, value: u32) {
        Ports.write(device.bus, device.device, device.function, offset, value);
    }

    fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str> {
        Platform::map_mmio(self, address, length)
    }

    fn page(&mut self) -> Option<u64> {
        self.frames.alloc()
    }

    fn tsc_khz(&self) -> u64 {
        self.tsc_khz
    }
}

/// Sin estado propio: cada controlador abre sus transportes.
struct Library;

impl<C> Module<C> for Library {
    fn start(&mut self, _: &mut C, _: &[pci::Device]) -> Result<(), &'static str> {
        Ok(())
    }
}

pub fn load<'a>() -> Box<dyn Module<Platform<'a>>> {
    Box::new(Library)
}
