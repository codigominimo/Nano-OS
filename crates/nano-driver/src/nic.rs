//! Entrega de una tarjeta de red al kernel desde un controlador cargable.

use crate::Host;
use crate::disk::Kernel;
use crate::virtio::Bus;
use core::ffi::c_void;
use nano_kernel::net::Nic;

/// Una tarjeta, como la ve el kernel. Vive lo que el sistema.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetCard {
    pub context: *mut c_void,
    pub mac: [u8; 6],
    pub send: extern "C" fn(*mut c_void, *const u8, usize),
    /// Copia la siguiente trama y devuelve su longitud; 0 si no hay.
    pub receive: extern "C" fn(*mut c_void, *mut u8, usize) -> usize,
}

extern "C" fn send<T: Nic>(context: *mut c_void, data: *const u8, length: usize) {
    // SAFETY: `context` es la tarjeta que registró `add`; el kernel pasa una
    // trama propia de `length` bytes, sin llamadas simultáneas.
    let (card, data) = unsafe {
        (
            &mut *context.cast::<T>(),
            core::slice::from_raw_parts(data, length),
        )
    };
    card.send(data);
}

extern "C" fn receive<T: Nic>(context: *mut c_void, data: *mut u8, length: usize) -> usize {
    // SAFETY: como en `send`.
    let (card, data) = unsafe {
        (
            &mut *context.cast::<T>(),
            core::slice::from_raw_parts_mut(data, length),
        )
    };
    card.receive(data).unwrap_or(0)
}

/// Entrega una tarjeta; su estado queda en un marco propio.
pub fn add<T: Nic>(host: &Host, card: T) -> Option<()> {
    const { assert!(size_of::<T>() <= 4096 && align_of::<T>() <= 4096) };
    let mac = card.mac();
    let state = Kernel(host).page()? as *mut T;
    // SAFETY: marco propio, alineado y con sitio; vive lo que el sistema.
    unsafe { state.write(card) };
    let table = NetCard {
        context: state.cast(),
        mac,
        send: send::<T>,
        receive: receive::<T>,
    };
    (host.net)(host.context, &table);
    Some(())
}

/// El lado del kernel: la tabla usada como tarjeta.
pub struct Loaded(pub NetCard);

impl Nic for Loaded {
    fn mac(&self) -> [u8; 6] {
        self.0.mac
    }

    fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
        let length = (self.0.receive)(self.0.context, frame.as_mut_ptr(), frame.len());
        (length > 0 && length <= frame.len()).then_some(length)
    }

    fn send(&mut self, frame: &[u8]) {
        (self.0.send)(self.0.context, frame.as_ptr(), frame.len());
    }
}
