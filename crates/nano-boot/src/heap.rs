//! Heap del kernel: un tramo de marcos contiguos, proporcional a la memoria de
//! la máquina, contabilizado por `nano_kernel::heap`.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use nano_kernel::heap::{BLOCK, HeapMap};
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};

/// Como poco, esto; de ahí, una dieciseisava parte de la memoria libre.
const LEAST: usize = 256 * 1024;
static BYTES: AtomicUsize = AtomicUsize::new(0);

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
    let mut bytes = (frames.free_bytes() as usize / 16).max(LEAST);
    loop {
        // El mapa de bloques va delante, en sus propias páginas.
        bytes = bytes.next_multiple_of(BLOCK * 64);
        let words = bytes / BLOCK / 64;
        let map_bytes = (words * 8).next_multiple_of(PAGE_SIZE as usize);
        let pages = (map_bytes + bytes).div_ceil(PAGE_SIZE as usize);
        if let Some(base) = frames.alloc_contiguous(pages) {
            // SAFETY: marcos recién reservados, mapeados en identidad y sin otro
            // uso; primera y única vez, así que no hay otra referencia al estado.
            unsafe {
                let map = core::slice::from_raw_parts_mut(base as *mut u64, words);
                let state = &mut *HEAP.0.get();
                state.base = (base as usize + map_bytes) as *mut u8;
                state.map = Some(HeapMap::new(map));
            }
            BYTES.store(bytes, Relaxed);
            return true;
        }
        // La memoria libre está troceada: se pide la mitad.
        if bytes <= LEAST {
            return false;
        }
        bytes /= 2;
    }
}

pub fn bytes() -> usize {
    BYTES.load(Relaxed)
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
        assert!(freed, "invalid heap free");
    }
}
