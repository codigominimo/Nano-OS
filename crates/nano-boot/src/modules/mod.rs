//! Catálogo de módulos de esta plataforma y lo que se les presta.

mod virtio_blk;
mod virtio_net;
mod virtio_pci;
mod virtio_rng;

use crate::cpu::rdtsc;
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

/// Espera activa a un dispositivo, medio segundo como mucho.
fn wait(tsc_khz: u64, mut ready: impl FnMut() -> bool) -> Result<(), &'static str> {
    let deadline = rdtsc() + tsc_khz * 500;
    while !ready() {
        if rdtsc() > deadline {
            return Err("el dispositivo no responde");
        }
        core::hint::spin_loop();
    }
    Ok(())
}

pub struct Platform<'a> {
    /// Discos que ofrecen los controladores activos.
    pub disks: &'a mut Vec<Box<dyn Disk>>,
    pub nics: &'a mut Vec<Box<dyn Nic>>,
    pub frames: &'a mut FrameAllocator<'static>,
    pub paging: &'a mut Paging,
    pub regions: &'static [MemoryRegion],
    pub tsc_khz: u64,
}

impl Platform<'_> {
    pub fn map_mmio(&mut self, address: u64, length: u64) -> Result<(), &'static str> {
        self.paging
            .map_mmio(self.frames, self.regions, address, length)
            .map_err(|_| "no se pudo mapear el dispositivo")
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
        &virtio_blk::MANIFEST,
        &virtio_net::MANIFEST,
    ]
    .iter()
    .any(|m| m.name == wanted.name && m.version == wanted.version)
}

/// Activa los módulos que pide el hardware e informa de lo que queda sin usar.
/// Los módulos siguen cargados el resto de la vida del sistema.
pub fn start(platform: &mut Platform, devices: &[pci::Device]) {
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
            manifest: &virtio_blk::MANIFEST,
            load: virtio_blk::load,
        },
        Entry {
            manifest: &virtio_net::MANIFEST,
            load: virtio_net::load,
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

    let active: Vec<_> = loaded.iter().filter(|l| l.active).collect();
    for d in devices {
        if !active.iter().any(|l| l.manifest.drives(d)) {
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
        catalog.len(),
        loaded.len(),
        active.len()
    );
    // No hay descarga en caliente: las instancias viven hasta el apagado.
    core::mem::forget(loaded);
}
