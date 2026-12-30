//! Memoria pedida en marcha: un solo tramo que crece y encoge, repartido por
//! un asignador que la devuelve cuando queda libre al final. Sin tope propio:
//! manda la memoria de la máquina.

use crate::{Error, sys};
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use nano_abi::{HEAP_BASE, call};

const PAGE: usize = 4096;
/// Los tamaños y direcciones van en múltiplos de esto: cabe un [`Hole`].
const UNIT: usize = 16;
/// Lo que se pide de más al crecer y lo que hace falta libre para devolver.
const STEP: usize = 64 * 1024;

/// Deja la memoria de la aplicación en `bytes` desde la dirección que devuelve.
/// Las aplicaciones que usan `alloc` no deben llamarla.
pub fn resize(bytes: usize) -> Result<*mut u8, Error> {
    // SAFETY: sin punteros; el kernel solo mapea su propio tramo.
    let result = unsafe { sys::call(call::MEMORY, bytes as u64, 0, 0) };
    match result == HEAP_BASE {
        true => Ok(HEAP_BASE as *mut u8),
        false => Err(Error::from_code(result)),
    }
}

/// Un hueco libre, escrito en su propio principio.
struct Hole {
    size: usize,
    next: *mut Hole,
}

struct State {
    /// Huecos por dirección, sin dos contiguos.
    first: *mut Hole,
    /// Bytes pedidos al kernel.
    size: usize,
}

struct Heap(UnsafeCell<State>);

// SAFETY: una aplicación tiene un solo hilo.
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap(UnsafeCell::new(State {
    first: core::ptr::null_mut(),
    size: 0,
}));

impl State {
    /// Añade el tramo `start..start + size`, uniéndolo a sus vecinos.
    ///
    /// # Safety
    /// El tramo es del montón, está libre y alineado a [`UNIT`].
    unsafe fn put(&mut self, start: usize, size: usize) {
        // SAFETY: los huecos de la lista son memoria libre del montón.
        unsafe {
            let mut link = &raw mut self.first;
            let mut before: *mut Hole = core::ptr::null_mut();
            while !(*link).is_null() && (*link as usize) < start {
                before = *link;
                link = &raw mut (*before).next;
            }
            let mut hole = Hole { size, next: *link };
            if start + size == hole.next as usize {
                hole.size += (*hole.next).size;
                hole.next = (*hole.next).next;
            }
            if !before.is_null() && before as usize + (*before).size == start {
                (*before).size += hole.size;
                (*before).next = hole.next;
            } else {
                *link = start as *mut Hole;
                (start as *mut Hole).write(hole);
            }
        }
    }

    /// Saca `size` bytes alineados a `align` del primer hueco donde quepan.
    unsafe fn take(&mut self, size: usize, align: usize) -> Option<usize> {
        // SAFETY: como en `put`.
        unsafe {
            let mut link = &raw mut self.first;
            while !(*link).is_null() {
                let hole = *link;
                let (start, end) = (hole as usize, hole as usize + (*hole).size);
                let at = start.checked_next_multiple_of(align)?;
                if at.checked_add(size).is_some_and(|to| to <= end) {
                    *link = (*hole).next;
                    if at > start {
                        self.put(start, at - start);
                    }
                    if end > at + size {
                        self.put(at + size, end - at - size);
                    }
                    return Some(at);
                }
                link = &raw mut (*hole).next;
            }
            None
        }
    }

    /// Devuelve al kernel las páginas libres del final.
    unsafe fn trim(&mut self) {
        // SAFETY: como en `put`.
        unsafe {
            let mut link = &raw mut self.first;
            while !(*link).is_null() && !(*(*link)).next.is_null() {
                link = &raw mut (*(*link)).next;
            }
            let last = *link;
            let end = HEAP_BASE as usize + self.size;
            if last.is_null() || last as usize + (*last).size != end {
                return;
            }
            let keep = (last as usize).next_multiple_of(PAGE);
            if end.saturating_sub(keep) < STEP || resize(keep - HEAP_BASE as usize).is_err() {
                return;
            }
            self.size = keep - HEAP_BASE as usize;
            match keep - last as usize {
                0 => *link = core::ptr::null_mut(),
                left => (*last).size = left,
            }
        }
    }
}

// SAFETY: cada tramo se entrega una vez y con la alineación pedida.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: un solo hilo y sin reentradas.
        unsafe {
            let state = &mut *self.0.get();
            let Some(size) = layout.size().max(1).checked_next_multiple_of(UNIT) else {
                return core::ptr::null_mut();
            };
            let align = layout.align().max(UNIT);
            if let Some(at) = state.take(size, align) {
                return at as *mut u8;
            }
            let Some(need) = size
                .checked_add(align)
                .and_then(|n| n.checked_next_multiple_of(PAGE))
            else {
                return core::ptr::null_mut();
            };
            // Con holgura para lo siguiente; si no cabe, lo justo.
            let grown = [need.max(STEP), need].into_iter().find(|&more| {
                state
                    .size
                    .checked_add(more)
                    .is_some_and(|total| resize(total).is_ok())
            });
            let Some(more) = grown else {
                return core::ptr::null_mut();
            };
            state.put(HEAP_BASE as usize + state.size, more);
            state.size += more;
            state
                .take(size, align)
                .map_or(core::ptr::null_mut(), |at| at as *mut u8)
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` salió de `alloc` con ese `layout`.
        unsafe {
            let state = &mut *self.0.get();
            state.put(
                pointer as usize,
                layout.size().max(1).next_multiple_of(UNIT),
            );
            state.trim();
        }
    }
}
