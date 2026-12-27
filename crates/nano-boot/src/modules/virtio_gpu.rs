//! `virtio-gpu`: la pantalla de máquinas virtuales. La imagen vive en la RAM
//! del invitado, con la resolución que pide el anfitrión, y hay que avisar al
//! dispositivo de cada cambio.

use super::Platform;
use crate::Exclusive;
use crate::cpu::rdtsc;
use crate::serial::Serial;
use crate::uefi::Display;
use alloc::boxed::Box;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_driver::virtio_gpu::Gpu;
use nano_kernel::module::{Activation, Arch, Capability, Kind, Manifest, Module, Version};
use nano_kernel::pci;

const SCREEN: Capability = Capability {
    name: "screen",
    version: 1,
};

pub static MANIFEST: Manifest = Manifest {
    name: "virtio-gpu",
    version: Version(1, 0, 0),
    archs: &[Arch::X86_64],
    kind: Kind::Driver,
    activation: Activation::OnHardware,
    provides: &[SCREEN],
    requires: &[super::virtio_pci::TRANSPORT],
    depends: &[],
    conflicts: &[],
    hardware: &[(0x1AF4, 0x1050)],
    classes: &[],
    ram_kib: 16 * 1024,
};

struct Screen {
    gpu: Gpu,
    display: Display,
    /// Ciclos de la última presentación y mínimo entre dos.
    shown: u64,
    pause: u64,
}

static SCREENS: Exclusive<Option<Screen>> = Exclusive(UnsafeCell::new(None));

impl Screen {
    fn present(&mut self) -> Result<(), &'static str> {
        self.shown = rdtsc();
        self.gpu.present()
    }
}

/// La pantalla que ofrece el controlador, si arrancó.
pub fn display() -> Option<Display> {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    unsafe { (*SCREENS.0.get()).as_ref().map(|s| s.display) }
}

/// Lleva a la pantalla lo dibujado. Sin `now`, como mucho unas 30 veces por
/// segundo: se puede llamar en cada sondeo.
pub fn present(now: bool) {
    // SAFETY: como en `display`.
    let found = unsafe { &mut *SCREENS.0.get() };
    if let Some(screen) = found
        && (now || rdtsc().wrapping_sub(screen.shown) >= screen.pause)
        && screen.present().is_err()
    {
        // Un dispositivo que deja de responder no frena al resto.
        *found = None;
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
        let Some(&found) = devices.first() else {
            return Ok(());
        };
        let mut gpu = Gpu::open(platform, found)?;
        let (width, height, bytes) = (gpu.width, gpu.height, gpu.bytes());
        let base = platform
            .frames
            .alloc_contiguous(bytes.div_ceil(4096) as usize)
            .ok_or("out of memory for the screen")?;
        // SAFETY: marcos recién reservados y mapeados en identidad.
        unsafe { core::ptr::write_bytes(base as *mut u8, 0, bytes as usize) };
        gpu.attach(base)?;

        let mut screen = Screen {
            gpu,
            display: Display {
                base,
                width,
                height,
                stride: width,
                bgr: true,
            },
            shown: 0,
            pause: platform.tsc_khz * 33,
        };
        screen.present()?;
        let _ = writeln!(Serial, "NANO screen=virtio-gpu {width}x{height}");
        // SAFETY: nadie dibuja en esta pantalla todavía.
        unsafe { *SCREENS.0.get() = Some(screen) };
        Ok(())
    }
}
