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
/// Fabricante y modelo de quien registró cada uno, para decirlo.
static DEVICES: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];
static SEEN: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
/// Avisos seguidos sin dueño, por origen. Uno atrasado es normal: el
/// dispositivo ya se atendió sondeando antes de poder interrumpir.
static STRAY: [AtomicU32; 128] = [const { AtomicU32::new(0) }; 128];
/// A partir de aquí es una línea que nadie va a callar.
const STORM: u32 = 1000;
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// `source` es el vector (x86-64) o la línea del controlador de interrupciones.
pub fn register(source: u32, device: (u16, u16), state: u64, handler: Handler) -> bool {
    let slot = COUNT.fetch_add(1, Ordering::Relaxed);
    if slot >= SLOTS {
        return false;
    }
    SOURCES[slot].store(source, Ordering::Relaxed);
    DEVICES[slot].store(
        u32::from(device.0) << 16 | u32::from(device.1),
        Ordering::Relaxed,
    );
    STATES[slot].store(state, Ordering::Relaxed);
    HANDLERS[slot].store(handler as usize, Ordering::Release);
    true
}

#[derive(Debug, PartialEq, Eq)]
pub enum Served {
    /// Nadie la reconoce: la línea debe enmascararse o no parará.
    Nobody,
    /// Atendida; la primera de ese dispositivo, con su fabricante y modelo.
    First(u16, u16),
    Again,
}

pub fn dispatch(source: u32) -> Served {
    let mut served = false;
    let mut first = None;
    for slot in 0..COUNT.load(Ordering::Relaxed).min(SLOTS) {
        let handler = HANDLERS[slot].load(Ordering::Acquire);
        if handler != 0 && SOURCES[slot].load(Ordering::Relaxed) == source {
            // SAFETY: solo `register` escribe aquí, y escribe un `Handler`.
            let handler = unsafe { core::mem::transmute::<usize, Handler>(handler) };
            if handler(STATES[slot].load(Ordering::Relaxed)) {
                served = true;
                if !SEEN[slot].swap(true, Ordering::Relaxed) {
                    first = Some(DEVICES[slot].load(Ordering::Relaxed));
                }
            }
        }
    }
    let stray = &STRAY[source as usize % STRAY.len()];
    if served {
        stray.store(0, Ordering::Relaxed);
    } else if stray.fetch_add(1, Ordering::Relaxed) < STORM {
        return Served::Again;
    }
    match first {
        Some(id) => Served::First((id >> 16) as u16, id as u16),
        None if served => Served::Again,
        None => Served::Nobody,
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
        assert!(register(7, (1, 2), 1, mine));
        assert!(register(8, (3, 4), 0, mine));
        assert_eq!(dispatch(7), Served::First(1, 2));
        assert_eq!(dispatch(7), Served::Again);
        // Uno suelto se tolera; una tormenta, no.
        for source in [8, 9] {
            for _ in 0..STORM {
                assert_eq!(dispatch(source), Served::Again);
            }
            assert_eq!(dispatch(source), Served::Nobody);
        }
    }
}
