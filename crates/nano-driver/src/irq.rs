//! Interrupciones de los controladores cargables. El kernel encamina la línea o
//! el vector y aquí se anota a quién llamar. Los controladores enlazados siguen
//! sondeando.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const SLOTS: usize = 16;

/// Atiende y silencia su dispositivo; `false` si la interrupción no era suya.
pub type Handler = extern "C" fn(u64) -> bool;

static HANDLERS: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static STATES: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static SOURCES: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static COUNT: AtomicUsize = AtomicUsize::new(0);
static SEEN: AtomicBool = AtomicBool::new(false);

/// `source` es el vector (x86-64) o la línea del controlador de interrupciones.
pub fn register(source: u32, state: u64, handler: Handler) -> bool {
    let slot = COUNT.fetch_add(1, Ordering::Relaxed);
    if slot >= SLOTS {
        return false;
    }
    SOURCES[slot].store(source, Ordering::Relaxed);
    STATES[slot].store(state, Ordering::Relaxed);
    HANDLERS[slot].store(handler as usize, Ordering::Release);
    true
}

#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    /// Nadie la reconoce: la línea debe enmascararse o no parará.
    Nobody,
    /// Atendida; la primera desde el arranque.
    First,
    Again,
}

pub fn dispatch(source: u32) -> Served {
    let mut served = false;
    for slot in 0..COUNT.load(Ordering::Relaxed).min(SLOTS) {
        let handler = HANDLERS[slot].load(Ordering::Acquire);
        if handler != 0 && SOURCES[slot].load(Ordering::Relaxed) == source {
            // SAFETY: solo `register` escribe aquí, y escribe un `Handler`.
            let handler = unsafe { core::mem::transmute::<usize, Handler>(handler) };
            served |= handler(STATES[slot].load(Ordering::Relaxed));
        }
    }
    match served {
        false => Served::Nobody,
        true if SEEN.swap(true, Ordering::Relaxed) => Served::Again,
        true => Served::First,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn mine(state: u64) -> bool {
        state == 1
    }

    #[test]
    fn calls_the_handlers_of_that_source() {
        assert!(register(7, 1, mine));
        assert!(register(8, 0, mine));
        assert_eq!(dispatch(7), Served::First);
        assert_eq!(dispatch(7), Served::Again);
        assert_eq!(dispatch(8), Served::Nobody);
        assert_eq!(dispatch(9), Served::Nobody);
    }
}
