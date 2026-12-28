//! Lo que cada controlador quiere hacer antes de que el sistema se apague, se
//! reinicie o se le retire. La lista la llena el kernel con lo que registran por
//! [`Host::on_stop`](crate::Host::on_stop).

use core::ffi::c_void;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Sitios: uno por dispositivo con algo que hacer.
const SLOTS: usize = 64;

pub type Stop = extern "C" fn(u64);

static FUNCTIONS: [AtomicUsize; SLOTS] = [const { AtomicUsize::new(0) }; SLOTS];
static STATES: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static OWNERS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// El controlador que está arrancando.
static CURRENT: AtomicU64 = AtomicU64::new(0);
/// Los que han entregado un disco o una red: no se pueden retirar.
static HELD: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

/// FNV-1a del nombre.
pub fn id(name: &str) -> u64 {
    name.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)
    })
}

/// El kernel va a llamar a la entrada de `name`.
pub fn entering(name: &str) {
    CURRENT.store(id(name), Ordering::Relaxed);
}

/// Quien está arrancando.
pub fn current() -> u64 {
    CURRENT.load(Ordering::Relaxed)
}

/// El que está arrancando ha entregado algo que el kernel usará siempre.
pub fn holds() {
    let owner = current();
    for slot in &HELD {
        match slot.compare_exchange(0, owner, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(found) if found == owner => return,
            Err(_) => {}
        }
    }
}

/// El `on_stop` que presta el kernel. `false` si ya no caben más.
pub extern "C" fn register(_: *mut c_void, state: u64, stop: Stop) -> bool {
    let slot = COUNT.fetch_add(1, Ordering::Relaxed);
    if slot >= SLOTS {
        return false;
    }
    STATES[slot].store(state, Ordering::Relaxed);
    OWNERS[slot].store(current(), Ordering::Relaxed);
    FUNCTIONS[slot].store(stop as usize, Ordering::Relaxed);
    true
}

fn call(slot: usize) -> bool {
    let function = FUNCTIONS[slot].swap(0, Ordering::Relaxed);
    if function == 0 {
        return false;
    }
    // SAFETY: solo `register` escribe aquí, y escribe un `Stop`.
    let stop = unsafe { core::mem::transmute::<usize, Stop>(function) };
    stop(STATES[slot].load(Ordering::Relaxed));
    true
}

fn slots() -> core::ops::Range<usize> {
    0..COUNT.load(Ordering::Relaxed).min(SLOTS)
}

/// Llama a cada uno, del último al primero, una sola vez. Devuelve cuántos.
pub fn run() -> usize {
    slots().rev().filter(|&slot| call(slot)).count()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Tiene un disco o una red en uso.
    InUse,
    /// No está cargado o no sabe pararse.
    CannotStop,
}

/// Para solo los dispositivos de `name`. Devuelve cuántos.
pub fn remove(name: &str) -> Result<usize, Refused> {
    let owner = id(name);
    if HELD.iter().any(|h| h.load(Ordering::Relaxed) == owner) {
        return Err(Refused::InUse);
    }
    let done = slots()
        .rev()
        .filter(|&slot| OWNERS[slot].load(Ordering::Relaxed) == owner && call(slot))
        .count();
    (done > 0).then_some(done).ok_or(Refused::CannotStop)
}

/// `rmmod`: para los dispositivos de `name`, les quita el acceso a memoria e
/// informa. `admin` es si quien lo pide puede.
pub fn rmmod<C: nano_kernel::pci::ConfigSpace>(
    name: &[u8],
    admin: bool,
    config: &mut C,
    write: impl FnMut(&mut C, nano_kernel::pci::Device, u32),
    out: &mut dyn core::fmt::Write,
) -> bool {
    let name = core::str::from_utf8(name).unwrap_or_default();
    if !admin {
        let _ = writeln!(out, "rmmod: permission denied");
        return false;
    }
    match remove(name) {
        Ok(_) => {
            nano_kernel::device::release(name, config, write);
            let _ = writeln!(out, "NANO module.{name}=removed");
            true
        }
        Err(Refused::InUse) => {
            let _ = writeln!(out, "rmmod: module {name} is in use");
            false
        }
        Err(Refused::CannotStop) => {
            let _ = writeln!(out, "rmmod: {name} is not loaded or cannot be removed");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CALLED: AtomicU64 = AtomicU64::new(0);

    extern "C" fn note(state: u64) {
        CALLED.fetch_add(state, Ordering::Relaxed);
    }

    #[test]
    fn removes_one_driver_and_keeps_the_ones_in_use() {
        entering("disk");
        register(core::ptr::null_mut(), 1, note);
        holds();
        entering("dog");
        register(core::ptr::null_mut(), 10, note);
        assert_eq!(remove("disk"), Err(Refused::InUse));
        assert_eq!(remove("dog"), Ok(1));
        assert_eq!(remove("dog"), Err(Refused::CannotStop));
        assert_eq!(CALLED.load(Ordering::Relaxed), 10);
        assert_eq!(run(), 1);
        assert_eq!(CALLED.load(Ordering::Relaxed), 11);
    }
}
