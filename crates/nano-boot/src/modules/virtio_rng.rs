//! Controlador virtio-rng (interfaz moderna de virtio 1.0), por sondeo.

use super::Platform;
use alloc::boxed::Box;
use alloc::vec::Vec;
use nano_driver::virtio::{Part, Transport};
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const ENTROPY: Capability = Capability {
    name: "entropy",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-rng",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[ENTROPY],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    // Transicional y moderno.
    hardware: &[(0x1AF4, 0x1005), (0x1AF4, 0x1044)],
    // Con dos dispositivos: una cola por cada uno y las tablas de su MMIO.
    classes: &[],
    ram_kib: 32,
};

const SAMPLE: u32 = 32;

fn sample(transport: &mut Transport) -> Result<[u8; SAMPLE as usize], &'static str> {
    transport.buffer()[..SAMPLE as usize].fill(0);
    let written = transport.request(&[Part {
        offset: 0,
        length: SAMPLE,
        device_writes: true,
    }])?;
    if written == 0 || written > SAMPLE {
        return Err("invalid response");
    }
    let mut out = [0; SAMPLE as usize];
    out.copy_from_slice(&transport.buffer()[..SAMPLE as usize]);
    Ok(out)
}

#[derive(Default)]
pub struct Rng {
    devices: Vec<Transport>,
}

pub fn load<'a>() -> Box<dyn Module<Platform<'a>>> {
    Box::new(Rng::default())
}

impl<'a> Module<Platform<'a>> for Rng {
    fn start(
        &mut self,
        platform: &mut Platform<'a>,
        devices: &[pci::Device],
    ) -> Result<(), &'static str> {
        for &device in devices {
            let mut transport = Transport::open(platform, device)?;
            // Dos muestras: el dispositivo debe escribir y no repetirse.
            let first = sample(&mut transport)?;
            let second = sample(&mut transport)?;
            if first == second {
                return Err("the entropy repeats");
            }
            nano_kernel::entropy::add(&first);
            nano_kernel::entropy::add(&second);
            self.devices.push(transport);
        }
        Ok(())
    }
}
