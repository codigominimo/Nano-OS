//! Teclados HID que no usan el protocolo de arranque (NKRO, compuestos y los que
//! no lo declaran): se lee su descriptor de informe y cada informe se convierte
//! en uno de arranque. No confía en el dispositivo.

use alloc::vec::Vec;

/// Página de usos de teclado.
const KEYBOARD: u32 = 7;
/// Ningún teclado real reparte sus teclas en más campos.
const MAX_FIELDS: usize = 16;

#[derive(Debug)]
struct Field {
    report: u8,
    bit: u32,
    size: u32,
    count: u32,
    first: u32,
    /// Un bit por tecla; si no, una lista de teclas pulsadas.
    bitmap: bool,
}

#[derive(Debug)]
pub struct Keys {
    fields: Vec<Field>,
    /// Los informes llevan delante su identificador.
    numbered: bool,
}

impl Keys {
    /// `None` si el descriptor no tiene teclas.
    pub fn parse(descriptor: &[u8]) -> Option<Self> {
        let (mut page, mut size, mut count, mut report) = (0, 0_u32, 0_u32, 0_u8);
        let (mut first, mut numbered) = (None, false);
        // Bits ya ocupados en cada informe.
        let mut offsets = [0_u32; 256];
        let mut fields = Vec::new();
        let mut rest = descriptor;
        while let [prefix, tail @ ..] = rest {
            let length = [0, 1, 2, 4][usize::from(prefix & 3)];
            let data = tail.get(..length)?;
            rest = &tail[length..];
            let value = data.iter().rev().fold(0_u32, |v, &b| v << 8 | u32::from(b));
            match prefix & 0xFC {
                0x04 => page = value,
                0x74 => size = value,
                0x94 => count = value,
                0x84 => (report, numbered) = (value as u8, true),
                // Uso mínimo, o el primero de los sueltos.
                0x18 => first = Some(value),
                0x08 => first = first.or(Some(value)),
                0x80 => {
                    let offset = &mut offsets[usize::from(report)];
                    let constant = value & 1 != 0;
                    let bitmap = value & 2 != 0;
                    let readable = if bitmap {
                        size == 1
                    } else {
                        (8..=16).contains(&size)
                    };
                    if page == KEYBOARD && !constant && readable && fields.len() < MAX_FIELDS {
                        fields.push(Field {
                            report,
                            bit: *offset,
                            size,
                            count: count.min(256),
                            first: first.unwrap_or(0),
                            bitmap,
                        });
                    }
                    *offset = offset.checked_add(size.checked_mul(count)?)?;
                    first = None;
                }
                // Las demás entradas principales solo vacían lo local.
                0x90 | 0xA0 | 0xB0 | 0xC0 => first = None,
                _ => {}
            }
        }
        (!fields.is_empty()).then_some(Self { fields, numbered })
    }

    /// El informe de arranque equivalente, o `None` si no trae teclas.
    pub fn boot(&self, data: &[u8]) -> Option<[u8; 8]> {
        let (report, data) = match (self.numbered, data) {
            (false, data) => (0, data),
            (true, [id, rest @ ..]) => (*id, rest),
            _ => return None,
        };
        let read = |bit: u32, size: u32| {
            (0..size).try_fold(0_u32, |value, index| {
                let at = bit.checked_add(index)? as usize;
                let set = u32::from(data.get(at / 8)? >> (at % 8) & 1);
                Some(value | set << index)
            })
        };
        let mut out = [0_u8; 8];
        let (mut used, mut found) = (2, false);
        for field in self.fields.iter().filter(|f| f.report == report) {
            for index in 0..field.count {
                let value = read(field.bit.checked_add(index * field.size)?, field.size)?;
                found = true;
                let usage = match (field.bitmap, value) {
                    (true, 0) | (false, 0) => continue,
                    (true, _) => field.first.checked_add(index)?,
                    (false, value) => field.first.checked_add(value)?,
                };
                match usage {
                    0xE0..=0xE7 => out[0] |= 1 << (usage - 0xE0),
                    1..=0xDF if used < out.len() => {
                        out[used] = usage as u8;
                        used += 1;
                    }
                    _ => {}
                }
            }
        }
        found.then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Modificadores y 104 teclas como mapa de bits, con identificador 2.
    const NKRO: &[u8] = &[
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, 0x02, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x75,
        1, 0x95, 8, 0x81, 0x02, 0x19, 0x00, 0x29, 0x67, 0x95, 104, 0x81, 0x02, 0xC0,
    ];

    #[test]
    fn nkro_bitmap() {
        let keys = Keys::parse(NKRO).unwrap();
        let mut report = [0_u8; 15];
        report[0] = 2;
        report[1] = 0b10; // Mayús izquierda.
        report[2] = 1 << 4; // Uso 4: la «a».
        assert_eq!(keys.boot(&report), Some([2, 0, 4, 0, 0, 0, 0, 0]));
        report[0] = 1;
        assert_eq!(keys.boot(&report), None);
        assert_eq!(keys.boot(&[2, 0]), None);
    }

    #[test]
    fn array_without_identifier() {
        let array = [0x05, 0x07, 0x19, 0, 0x29, 0x65, 0x75, 8, 0x95, 6, 0x81, 0];
        let keys = Keys::parse(&array).unwrap();
        assert_eq!(
            keys.boot(&[4, 5, 0, 0, 0, 0]),
            Some([0, 0, 4, 5, 0, 0, 0, 0])
        );
        assert!(Keys::parse(&[0x05, 0x01, 0x75, 8, 0x95, 2, 0x81, 2]).is_none());
    }
}
