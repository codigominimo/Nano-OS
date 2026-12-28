//! Catálogo de módulos de esta plataforma y lo que se les presta.

mod card;
mod intel_net;
mod pcnet;
mod realtek_net;
pub mod usb_input;
pub mod virtio_gpu;
pub mod virtio_input;
mod virtio_net;
mod virtio_pci;
mod virtio_rng;
mod vmxnet3;

use crate::heap;
use crate::paging::Paging;
use crate::serial::Serial;
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::fmt::Write;
use nano_kernel::install::Disk;
use nano_kernel::memory::{FrameAllocator, MemoryRegion};
use nano_kernel::module::{self, Arch, Entry, Event, Manifest};
use nano_kernel::net::Nic;
use nano_kernel::pci;

pub struct Platform<'a> {
    /// Discos que ofrecen los controladores activos.
    pub disks: &'a mut Vec<Box<dyn Disk>>,
    pub nics: &'a mut Vec<Box<dyn Nic>>,
    pub frames: &'a mut FrameAllocator<'static>,
    pub paging: &'a mut Paging,
    pub regions: &'static [MemoryRegion],
    pub tsc_khz: u64,
    /// El dispositivo que se está ofreciendo a un controlador cargable.
    pub grant: Option<nano_kernel::device::Grant>,
}

impl Platform<'_> {
    pub fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str> {
        self.paging
            .map_mmio(self.frames, self.regions, address, length)
            .map_err(|_| "could not map the device")
    }

    /// Heap ocupado menos marcos libres: su diferencia es la RAM consumida.
    fn used_bytes(&self) -> u64 {
        (heap::used_bytes() as u64).wrapping_sub(self.frames.free_bytes())
    }
}

/// ¿Trae este kernel el controlador que declara el catálogo?
pub fn has(wanted: &Manifest) -> bool {
    [
        &virtio_pci::MANIFEST,
        &virtio_rng::MANIFEST,
        &virtio_net::MANIFEST,
        &intel_net::MANIFEST,
        &realtek_net::MANIFEST,
        &pcnet::MANIFEST,
        &vmxnet3::MANIFEST,
        &usb_input::MANIFEST,
        &virtio_input::MANIFEST,
        &virtio_gpu::MANIFEST,
    ]
    .iter()
    .any(|m| m.name == wanted.name && m.version == wanted.version)
}

/// Activa los módulos que pide el hardware e informa de lo que queda sin usar.
/// Los módulos siguen cargados el resto de la vida del sistema.
pub fn start(platform: &mut Platform, devices: &[pci::Device]) -> Summary {
    let catalog = [
        Entry {
            manifest: &virtio_pci::MANIFEST,
            load: virtio_pci::load,
        },
        Entry {
            manifest: &virtio_rng::MANIFEST,
            load: virtio_rng::load,
        },
        Entry {
            manifest: &virtio_net::MANIFEST,
            load: virtio_net::load,
        },
        Entry {
            manifest: &intel_net::MANIFEST,
            load: intel_net::load,
        },
        Entry {
            manifest: &realtek_net::MANIFEST,
            load: realtek_net::load,
        },
        Entry {
            manifest: &pcnet::MANIFEST,
            load: pcnet::load,
        },
        Entry {
            manifest: &vmxnet3::MANIFEST,
            load: vmxnet3::load,
        },
        Entry {
            manifest: &usb_input::MANIFEST,
            load: usb_input::load,
        },
        Entry {
            manifest: &virtio_input::MANIFEST,
            load: virtio_input::load,
        },
        Entry {
            manifest: &virtio_gpu::MANIFEST,
            load: virtio_gpu::load,
        },
    ];

    let mut before = 0;
    let loaded = module::start(
        &catalog,
        Arch::X86_64,
        devices,
        platform,
        |platform, manifest, event| {
            let name = manifest.name;
            let _ = match event {
                Event::Starting => {
                    before = platform.used_bytes();
                    Ok(())
                }
                Event::Active => {
                    let bytes = platform.used_bytes().wrapping_sub(before);
                    let drives = devices.iter().filter(|d| manifest.drives(d)).count();
                    writeln!(
                        Serial,
                        "NANO module.{name}=active devices={drives} ram_bytes={bytes} declared_kib={}",
                        manifest.ram_kib
                    )
                }
                Event::Failed(failure) => {
                    writeln!(Serial, "NANO module.{name}=failed {failure:?}")
                }
            };
        },
    );

    let summary = Summary {
        installed: catalog.len(),
        loaded: loaded.len(),
        active: loaded.iter().filter(|l| l.active).count(),
        claimed: devices
            .iter()
            .filter(|d| loaded.iter().any(|l| l.active && l.manifest.drives(d)))
            .copied()
            .collect(),
    };
    for d in devices {
        let owner = loaded.iter().find(|l| l.active && l.manifest.drives(d));
        if let Some(owner) = owner {
            nano_kernel::device::claimed(*d, owner.manifest.name);
        }
    }
    // No hay descarga en caliente: las instancias viven hasta el apagado.
    core::mem::forget(loaded);
    summary
}

/// Lo que hicieron los módulos enlazados en el kernel.
pub struct Summary {
    installed: usize,
    loaded: usize,
    active: usize,
    pub claimed: Vec<pci::Device>,
}

impl Summary {
    /// Informa de lo que nadie usa, tras cargar también los de paquete.
    pub fn report(&self, devices: &[pci::Device], external: &[pci::Device]) {
        for d in devices {
            if !self.claimed.contains(d) && !external.contains(d) {
                let _ = writeln!(
                    Serial,
                    "NANO hw.unclaimed {:02x}:{:02x}.{} {:04x}:{:04x}",
                    d.bus, d.device, d.function, d.vendor, d.id
                );
            }
        }
        let _ = writeln!(
            Serial,
            "NANO modules installed={} loaded={} active={}",
            self.installed, self.loaded, self.active
        );
    }
}
