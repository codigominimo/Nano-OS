//! Punteros HID de posición absoluta (tabletas, pantallas táctiles sencillas y
//! consolas remotas): se lee su descriptor de informe para saber dónde va cada
//! dato. No confía en el dispositivo.

use nano_abi::input::Event;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Axis {
    bit: u32,
    bits: u32,
    max: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tablet {
    /// Identificador de informe, o 0 si no lleva.
    report: u8,
    /// Primer bit y número de botones.
    buttons: (u32, u32),
    x: Axis,
    y: Axis,
}

impl Tablet {
    /// `None` si el descriptor no tiene dos ejes absolutos en un informe.
    pub fn parse(descriptor: &[u8]) -> Option<Self> {
        let (mut page, mut max, mut size, mut count, mut report) = (0, 0, 0, 0, 0);
        let (mut usages, mut used) = ([0_u32; 8], 0);
        let mut offset: u32 = 0;
        let (mut x, mut y, mut buttons) = (None, None, (0, 0));
        let mut rest = descriptor;
        while let [prefix, tail @ ..] = rest {
            let length = [0, 1, 2, 4][usize::from(prefix & 3)];
            let data = tail.get(..length)?;
            rest = &tail[length..];
            let value = data.iter().rev().fold(0_u32, |v, &b| v << 8 | u32::from(b));
            match prefix & 0xFC {
                0x04 => page = value,
                0x24 => max = value,
                0x74 => size = value,
                0x94 => count = value,
                0x84 => {
                    // Los ejes deben ir en un mismo informe.
                    if x.is_none() {
                        (report, offset, buttons) = (value as u8, 0, (0, 0));
                    } else if value as u8 != report {
                        break;
                    }
                }
                0x08 if used < usages.len() => {
                    usages[used] = value;
                    used += 1;
                }
                0x80 => {
                    let bits = size.checked_mul(count)?;
                    // Datos variables; los ejes, además, absolutos.
                    if value & 0x03 == 0x02 {
                        if page == 9 && size == 1 {
                            buttons = (offset, count.min(3));
                        }
                        for index in 0..count.min(usages.len() as u32) {
                            if page != 1 || value & 0x04 != 0 || used == 0 {
                                break;
                            }
                            let usage = usages[(index as usize).min(used - 1)];
                            let axis = Axis {
                                bit: offset.checked_add(index.checked_mul(size)?)?,
                                bits: size,
                                max,
                            };
                            match usage {
                                0x30 => x = Some(axis),
                                0x31 => y = Some(axis),
                                _ => {}
                            }
                        }
                    }
                    offset = offset.checked_add(bits)?;
                    used = 0;
                }
                // Las demás entradas principales solo vacían lo local.
                0x90 | 0xA0 | 0xB0 | 0xC0 => used = 0,
                _ => {}
            }
        }
        let (x, y) = (x?, y?);
        let valid = |a: Axis| a.max > 0 && (1..=32).contains(&a.bits);
        (valid(x) && valid(y)).then_some(Self {
            report,
            buttons,
            x,
            y,
        })
    }

    pub fn event(&self, data: &[u8]) -> Option<Event> {
        let data = match (self.report, data) {
            (0, data) => data,
            (id, [first, rest @ ..]) if *first == id => rest,
            _ => return None,
        };
        let field = |bit: u32, bits: u32| {
            (0..bits).try_fold(0_u32, |value, index| {
                let at = bit.checked_add(index)? as usize;
                let set = u32::from(data.get(at / 8)? >> (at % 8) & 1);
                Some(value | set << index)
            })
        };
        let axis = |a: Axis| {
            let value = u64::from(field(a.bit, a.bits)?.min(a.max));
            Some((value * 0x7FFF / u64::from(a.max)) as u16)
        };
        Some(Event::Pointer {
            x: axis(self.x)?,
            y: axis(self.y)?,
            buttons: field(self.buttons.0, self.buttons.1)? as u8,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El de la tableta USB de QEMU.
    const QEMU: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05,
        0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x35, 0x00,
        0x46, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81,
        0x25, 0x7F, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
    ];

    #[test]
    fn qemu_tablet() {
        let tablet = Tablet::parse(QEMU).unwrap();
        let report = [0b001, 0xFF, 0x7F, 0x00, 0x40, 0];
        assert_eq!(
            tablet.event(&report),
            Some(Event::Pointer {
                x: 0x7FFF,
                y: 0x4000,
                buttons: 1
            })
        );
        assert_eq!(tablet.event(&report[..3]), None);
    }

    #[test]
    fn relative_mice_are_not_tablets() {
        let relative = [
            0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x25, 0x7F, 0x75, 8, 0x95, 2, 0x81, 6,
        ];
        assert_eq!(Tablet::parse(&relative), None);
        assert_eq!(Tablet::parse(&[0x26, 0xFF]), None);
    }
}
