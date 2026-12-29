//! La IOMMU de la máquina: confina a cada controlador cargable a la memoria que
//! él mismo pidió. Los integrados en el kernel siguen viendo toda la RAM.

use crate::{arch, println};
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::pci;
use nano_kernel::vtd::Memory;

/// El kernel tiene un solo hilo y esto no se toca desde interrupciones.
struct Global(UnsafeCell<Option<arch::Iommu>>);
// SAFETY: ver arriba.
unsafe impl Sync for Global {}

static UNIT: Global = Global(UnsafeCell::new(None));

fn unit() -> &'static mut Option<arch::Iommu> {
    // SAFETY: ver `Global`; ninguna llamada guarda la referencia.
    unsafe { &mut *UNIT.0.get() }
}

struct Frames<'a, 'b>(&'a mut FrameAllocator<'b>);

impl Memory for Frames<'_, '_> {
    fn page(&mut self) -> Option<u64> {
        let frame = self.0.alloc()?;
        // SAFETY: marco libre recién reservado y mapeado en identidad.
        unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
        Some(frame)
    }

    // SAFETY (las cuatro): tablas propias o registros mapeados en identidad.
    fn read(&mut self, address: u64) -> u64 {
        unsafe { (address as *const u64).read_volatile() }
    }

    fn write(&mut self, address: u64, value: u64) {
        arch::barrier();
        unsafe { (address as *mut u64).write_volatile(value) }
    }

    fn read32(&mut self, address: u64) -> u32 {
        unsafe { (address as *const u32).read_volatile() }
    }

    fn write32(&mut self, address: u64, value: u32) {
        arch::barrier();
        unsafe { (address as *mut u32).write_volatile(value) }
    }

    /// Las unidades de las máquinas `virt` consultan la caché.
    fn flush(&mut self, _: u64) {}
}

/// Enciende la IOMMU que anuncie el árbol, si la hay.
pub fn start(frames: &mut FrameAllocator, base: Option<u64>) {
    let Some(base) = base else {
        println!("NANO iommu=none");
        return;
    };
    match arch::Iommu::enable(&mut Frames(frames), base) {
        Ok(found) => {
            *unit() = Some(found);
            println!("NANO iommu={}", arch::IOMMU_NAME);
        }
        Err(error) => println!("NANO iommu=off error={error}"),
    }
}

fn source(d: pci::Device) -> u16 {
    u16::from(d.bus) << 8 | u16::from(d.device) << 3 | u16::from(d.function)
}

/// Deja que `device` use `page` y, a la primera, le quita todo lo demás.
/// `false` si hay IOMMU y no se pudo.
pub fn allow(frames: &mut FrameAllocator, device: pci::Device, page: u64) -> bool {
    // Los discos USB no son dispositivos PCI: su memoria la usa el xHCI.
    let Some(iommu) = unit()
        .as_mut()
        .filter(|_| device.bus != nano_driver::USB_BUS)
    else {
        return true;
    };
    let memory = &mut Frames(frames);
    let source = source(device);
    iommu
        .confine(memory, source)
        // Los avisos por mensaje son escrituras y también se traducen.
        .and_then(|()| match arch::message_page() {
            Some(message) => iommu.map(memory, source, message),
            None => Ok(()),
        })
        .and_then(|()| iommu.map(memory, source, page))
        .is_ok()
}

/// El controlador no se quedó con `device`.
pub fn release(frames: &mut FrameAllocator, device: pci::Device) {
    if let Some(iommu) = unit().as_mut() {
        // Si falla, el dispositivo se queda confinado.
        let _ = iommu.release(&mut Frames(frames), source(device));
    }
}

/// Informa de los accesos que la IOMMU ha rechazado.
pub fn report_faults(frames: &mut FrameAllocator) {
    let Some(iommu) = unit().as_mut() else {
        return;
    };
    let memory = &mut Frames(frames);
    for _ in 0..8 {
        let Some((source, address, reason)) = iommu.fault(memory) else {
            break;
        };
        println!(
            "NANO iommu.fault {:02x}:{:02x}.{} address={address:#x} reason={reason:#x}",
            source >> 8,
            source >> 3 & 0x1F,
            source & 7
        );
    }
}
