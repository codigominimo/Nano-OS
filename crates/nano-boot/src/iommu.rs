//! La IOMMU del equipo: confina a cada controlador cargable a la memoria que
//! él mismo pidió. Los integrados en el kernel siguen viendo toda la RAM.

use crate::serial::Serial;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::pci;
use nano_kernel::vtd::{self, Vtd};

/// El kernel tiene un solo hilo y esto no se toca desde interrupciones.
struct Global(UnsafeCell<State>);
// SAFETY: ver arriba.
unsafe impl Sync for Global {}

struct State {
    units: [u64; 8],
    found: usize,
    vtd: Option<Vtd>,
}

static STATE: Global = Global(UnsafeCell::new(State {
    units: [0; 8],
    found: 0,
    vtd: None,
}));

fn state() -> &'static mut State {
    // SAFETY: ver `Global`; ninguna llamada guarda la referencia.
    unsafe { &mut *STATE.0.get() }
}

struct Frames<'a>(&'a mut FrameAllocator<'static>);

impl vtd::Memory for Frames<'_> {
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
        unsafe { (address as *mut u64).write_volatile(value) }
    }

    fn read32(&mut self, address: u64) -> u32 {
        unsafe { (address as *const u32).read_volatile() }
    }

    fn write32(&mut self, address: u64, value: u32) {
        unsafe { (address as *mut u32).write_volatile(value) }
    }

    fn flush(&mut self, address: u64) {
        // SAFETY: `clflush` existe en todo x86-64 y la dirección es válida.
        unsafe { core::arch::x86_64::_mm_clflush(address as *const u8) }
    }
}

/// Anota las unidades que describe la tabla `DMAR`.
pub fn found(dmar: &[u8]) {
    let state = state();
    for base in vtd::units(dmar) {
        if let Some(slot) = state.units.get_mut(state.found) {
            *slot = base;
            state.found += 1;
        }
    }
}

/// Enciende lo encontrado. `map` mapea los registros de cada unidad.
pub fn start(
    frames: &mut FrameAllocator<'static>,
    mut map: impl FnMut(&mut FrameAllocator<'static>, u64) -> bool,
) {
    let state = state();
    let units = &state.units[..state.found];
    if units.is_empty() {
        let _ = writeln!(Serial, "NANO iommu=none");
        return;
    }
    let result = if units.iter().all(|&base| map(frames, base)) {
        Vtd::enable(&mut Frames(frames), units.iter().copied())
    } else {
        Err("could not map the IOMMU")
    };
    match result {
        Ok(vtd) => {
            state.vtd = Some(vtd);
            let _ = writeln!(Serial, "NANO iommu=vt-d units={}", state.found);
        }
        Err(error) => {
            let _ = writeln!(Serial, "NANO iommu=off error={error}");
        }
    }
}

fn source(d: pci::Device) -> u16 {
    u16::from(d.bus) << 8 | u16::from(d.device) << 3 | u16::from(d.function)
}

/// Deja que `device` use `page` y, a la primera, le quita todo lo demás.
/// `false` si hay IOMMU y no se pudo.
pub fn allow(frames: &mut FrameAllocator<'static>, device: pci::Device, page: u64) -> bool {
    // Los discos USB no son dispositivos PCI: su memoria la usa el xHCI.
    let Some(vtd) = state().vtd.as_mut().filter(|_| device.bus != 0xFF) else {
        return true;
    };
    let memory = &mut Frames(frames);
    vtd.confine(memory, source(device))
        .and_then(|()| vtd.map(memory, source(device), page))
        .is_ok()
}

/// El controlador no se quedó con `device`.
pub fn release(frames: &mut FrameAllocator<'static>, device: pci::Device) {
    if let Some(vtd) = state().vtd.as_mut() {
        // Si falla, el dispositivo se queda confinado.
        let _ = vtd.release(&mut Frames(frames), source(device));
    }
}

/// Informa de los accesos que la IOMMU ha rechazado.
pub fn report_faults(frames: &mut FrameAllocator<'static>) {
    let Some(vtd) = state().vtd.as_mut() else {
        return;
    };
    let memory = &mut Frames(frames);
    for _ in 0..8 {
        let Some((source, address, reason)) = vtd.fault(memory) else {
            break;
        };
        let _ = writeln!(
            Serial,
            "NANO iommu.fault {:02x}:{:02x}.{} address={address:#x} reason={reason:#x}",
            source >> 8,
            source >> 3 & 0x1F,
            source & 7
        );
    }
}
