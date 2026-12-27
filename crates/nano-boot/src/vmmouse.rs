//! Ratón absoluto de VMware (también en QEMU y VirtualBox): se habla con el
//! hipervisor por el puerto 0x5658. Acompaña al PS/2, que sigue avisando.

use crate::serial::Serial;
use core::arch::asm;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use nano_abi::input::Event;

const MAGIC: u32 = 0x564D_5868;
const GET_VERSION: u32 = 10;
const DATA: u32 = 39;
const STATUS: u32 = 40;
const COMMAND: u32 = 41;
const READ_ID: u32 = 0x4541_4552;
const ABSOLUTE: u32 = 0x5342_4152;
const VERSION: u32 = 0x3442_554A;

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Orden al hipervisor; devuelve `eax`, `ebx`, `ecx` y `edx`.
fn call(command: u32, argument: u32) -> [u32; 4] {
    let (eax, ecx, edx): (u32, u32, u32);
    let ebx: u64;
    // SAFETY: sin hipervisor es la lectura de un puerto sin dueño, que no
    // cambia nada. `rbx` se restaura porque LLVM lo reserva.
    unsafe {
        asm!(
            "xchg {b:r}, rbx",
            "in eax, dx",
            "xchg {b:r}, rbx",
            b = inout(reg) u64::from(argument) => ebx,
            inout("eax") MAGIC => eax,
            inout("ecx") command => ecx,
            inout("edx") 0x5658_u32 => edx,
            options(nomem, nostack),
        );
    }
    let ebx = ebx as u32;
    [eax, ebx, ecx, edx]
}

/// `true` si hay hipervisor con este ratón y queda en modo absoluto.
pub fn init() -> bool {
    let [eax, ebx, ..] = call(GET_VERSION, !MAGIC);
    if ebx != MAGIC || eax == u32::MAX {
        return false;
    }
    call(COMMAND, READ_ID);
    let ready = call(STATUS, 0)[0] & 0xFFFF != 0 && call(DATA, 1)[0] == VERSION;
    if ready {
        call(COMMAND, ABSOLUTE);
        ACTIVE.store(true, Ordering::Relaxed);
        let _ = writeln!(Serial, "NANO input.vmmouse");
    }
    ready
}

/// Entrega lo pendiente; `true` si había algo.
pub fn poll(mut event: impl FnMut(Event)) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let mut found = false;
    for _ in 0..16 {
        let waiting = call(STATUS, 0)[0];
        // Estado de error o cola sin un paquete entero.
        if waiting >> 16 == 0xFFFF || waiting & 0xFFFF < 4 {
            break;
        }
        let [flags, x, y, _] = call(DATA, 4);
        // Izquierdo, derecho y central.
        let buttons = u8::from(flags & 0x20 != 0)
            | u8::from(flags & 0x10 != 0) << 1
            | u8::from(flags & 0x08 != 0) << 2;
        let axis = |v: u32| (v.min(0xFFFF) >> 1) as u16;
        event(Event::Pointer {
            x: axis(x),
            y: axis(y),
            buttons,
        });
        found = true;
    }
    found
}
