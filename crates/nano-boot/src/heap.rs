//! Heap del kernel: un tramo fijo de marcos contiguos, contabilizado por
//! `nano_kernel::heap`.

use crate::Exclusive;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use nano_kernel::heap::{BLOCK, HeapMap};
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};

pub const BYTES: usize = 256 * 1024;
const WORDS: usize = BYTES / BLOCK / 64;

static BITMAP: Exclusive<[u64; WORDS]> = Exclusive(UnsafeCell::new([0; WORDS]));

struct State {
    base: *mut u8,
    map: Option<HeapMap<'static>>,
}

struct KernelHeap(UnsafeCell<State>);
// SAFETY: una sola CPU y el kernel no es reentrante: las interrupciones que
// llegan mientras ejecuta (el temporizador) no asignan.
unsafe impl Sync for KernelHeap {}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(UnsafeCell::new(State {
    base: core::ptr::null_mut(),
    map: None,
}));

/// Antes de llamarla, toda reserva falla.
///
/// # Safety
/// Llamar una sola vez, con los marcos libres mapeados en identidad.
pub unsafe fn init(frames: &mut FrameAllocator) -> bool {
    let Some(base) = frames.alloc_contiguous(BYTES / PAGE_SIZE as usize) else {
        return false;
    };
    // SAFETY: primera y única vez, así que no hay otra referencia al estado.
    unsafe {
        let state = &mut *HEAP.0.get();
        state.base = base as *mut u8;
        state.map = Some(HeapMap::new(&mut *BITMAP.0.get()));
    }
    true
}

pub fn used_bytes() -> usize {
    // SAFETY: lectura sin ninguna reserva en curso (una sola CPU).
    unsafe { (*HEAP.0.get()).map.as_ref().map_or(0, HeapMap::used_bytes) }
}

// SAFETY: `HeapMap` nunca entrega tramos solapados y respeta la alineación.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: acceso exclusivo, ver `Sync`.
        let state = unsafe { &mut *self.0.get() };
        let offset = state
            .map
            .as_mut()
            .and_then(|map| map.alloc(layout.size(), layout.align()));
        // SAFETY: el desplazamiento está dentro del heap.
        offset.map_or(core::ptr::null_mut(), |o| unsafe { state.base.add(o) })
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: acceso exclusivo, ver `Sync`.
        let state = unsafe { &mut *self.0.get() };
        let offset = pointer as usize - state.base as usize;
        let freed = state
            .map
            .as_mut()
            .is_some_and(|map| map.free(offset, layout.size()));
        assert!(freed, "liberación inválida en el heap");
    }
}
