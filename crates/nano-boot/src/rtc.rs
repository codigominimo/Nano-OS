//! El reloj de la placa (CMOS), que se supone en UTC.

use crate::cpu::{inb, outb};

fn register(index: u8) -> u8 {
    outb(0x70, index);
    inb(0x71)
}

/// Segundos desde 1970, o 0 si no hay reloj.
pub fn read() -> u64 {
    // Mientras se actualiza, los registros no valen.
    let mut spins = 0;
    while register(0x0A) & 0x80 != 0 && spins < 10_000 {
        spins += 1;
    }
    let format = register(0x0B);
    let value = |index| {
        let raw = register(index);
        let raw = match format & 4 != 0 {
            true => raw,
            false => (raw & 0x0F) + ((raw >> 4) & 7) * 10 + (raw >> 7) * 80,
        };
        u64::from(raw)
    };
    let mut hour = register(4);
    let afternoon = format & 2 == 0 && hour & 0x80 != 0;
    hour &= 0x7F;
    let mut hour = u64::from(match format & 4 != 0 {
        true => hour,
        false => (hour & 0x0F) + (hour >> 4) * 10,
    });
    if format & 2 == 0 {
        hour = hour % 12 + if afternoon { 12 } else { 0 };
    }
    let (year, month, day) = (2000 + value(9), value(8), value(7));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    nano_kernel::system::epoch(year, month, day, hour, value(2), value(0))
}
