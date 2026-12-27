//! Dispositivos I2C y SPI que declaran las tablas ACPI. No es un intérprete de
//! AML: localiza los objetos `Device` y, dentro de cada uno, su identificador y
//! los descriptores de recurso, también los que construye un método. No confía
//! en el firmware.

use alloc::vec::Vec;

/// Identificadores de los controladores de bus que se sabrán manejar.
const CONTROLLERS: [&str; 10] = [
    // Intel Bay Trail, Cherry Trail y Broadwell.
    "80860F41", "808622C1", "INT33C2", "INT33C3", "INT3432", "INT3433", // AMD.
    "AMDI0010", "AMD0010", // SPI de Intel.
    "8086228E", "INT33C0",
];

/// Identificador ACPI, como `PNP0C50` o `FTSC1000`.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Id {
    text: [u8; 8],
    length: u8,
}

impl Id {
    fn new(text: &[u8]) -> Self {
        let mut id = Self::default();
        for &byte in text.iter().take(8).take_while(|b| b.is_ascii_graphic()) {
            id.text[usize::from(id.length)] = byte;
            id.length += 1;
        }
        id
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..usize::from(self.length)]).unwrap_or("")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bus {
    I2c { address: u16, speed: u32 },
    Spi { select: u16, speed: u32 },
}

/// Un dispositivo conectado a un bus serie.
#[derive(PartialEq, Eq, Debug)]
pub struct Peripheral<'a> {
    pub id: Id,
    /// Habla HID sobre ese bus.
    pub hid: bool,
    pub bus: Bus,
    /// Ruta ACPI del controlador del que cuelga.
    pub controller: &'a str,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Found<'a> {
    Peripheral(Peripheral<'a>),
    /// Un controlador de bus; `base` es 0 si la tabla no la trae fija.
    Controller {
        id: Id,
        name: &'a str,
        base: u32,
    },
}

/// Longitud de un paquete (incluida ella misma) y cuántos bytes ocupa.
fn package_length(data: &[u8]) -> Option<(usize, usize)> {
    let lead = usize::from(*data.first()?);
    let extra = lead >> 6;
    if extra == 0 {
        return Some((lead & 0x3F, 1));
    }
    let mut length = lead & 0x0F;
    for index in 0..extra {
        length |= usize::from(*data.get(1 + index)?) << (4 + 8 * index);
    }
    Some((length, 1 + extra))
}

/// El último segmento de un nombre y lo que ocupa el nombre entero.
fn name(data: &[u8]) -> Option<(&str, usize)> {
    let mut at = data
        .iter()
        .take_while(|&&b| b == b'\\' || b == b'^')
        .count();
    let segments = match *data.get(at)? {
        0x2E => {
            at += 1;
            2
        }
        0x2F => {
            at += 2;
            usize::from(*data.get(at - 1)?)
        }
        _ => 1,
    };
    let end = at.checked_add(segments.checked_mul(4)?)?;
    let all = data.get(at..end)?;
    let valid = |&b: &u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
    if segments == 0 || !all.iter().all(valid) {
        return None;
    }
    let last = core::str::from_utf8(&all[all.len() - 4..]).ok()?;
    Some((last, end))
}

struct Device<'a> {
    name: &'a str,
    start: usize,
    end: usize,
}

fn devices(table: &[u8]) -> Vec<Device<'_>> {
    let mut found = Vec::new();
    for at in 0..table.len().saturating_sub(2) {
        // `DeviceOp`.
        if table[at..at + 2] != [0x5B, 0x82] {
            continue;
        }
        let body = &table[at + 2..];
        let Some((length, used)) = package_length(body) else {
            continue;
        };
        let Some((name, taken)) = body.get(used..length).and_then(name) else {
            continue;
        };
        found.push(Device {
            name,
            start: at + 2 + used + taken,
            end: at + 2 + length,
        });
    }
    found
}

/// El valor de `Name (key, ...)`: una cadena o un identificador comprimido.
fn identifier(body: &[u8], key: &[u8; 4]) -> Option<Id> {
    let at = body
        .windows(5)
        .position(|w| w[0] == 0x08 && w[1..] == *key)?;
    match body.get(at + 5..)? {
        [0x0D, text @ ..] => Some(Id::new(text.split(|&b| b == 0).next()?)),
        [0x0C, a, b, c, d, ..] => {
            let value = u32::from_be_bytes([*a, *b, *c, *d]);
            let letter = |shift: u32| 0x40 + (value >> shift & 0x1F) as u8;
            let hex = |shift: u32| b"0123456789ABCDEF"[(value >> shift & 0xF) as usize];
            Some(Id::new(&[
                letter(26),
                letter(21),
                letter(16),
                hex(12),
                hex(8),
                hex(4),
                hex(0),
            ]))
        }
        _ => None,
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

/// El descriptor de bus serie que empieza en `data`: el bus y su controlador.
fn serial_bus(data: &[u8]) -> Option<(Bus, &str)> {
    if data.first() != Some(&0x8E) {
        return None;
    }
    let whole = data.get(..3 + usize::from(u16_at(data, 1)?))?;
    if !matches!(whole.get(3), Some(1 | 2)) {
        return None;
    }
    let extra = usize::from(u16_at(whole, 10)?);
    let speed = u32_at(whole, 12)?;
    let bus = match (*whole.get(5)?, extra) {
        (1, 6..) => Bus::I2c {
            address: u16_at(whole, 16)?,
            speed,
        },
        (2, 9..) => Bus::Spi {
            select: u16_at(whole, 19)?,
            speed,
        },
        _ => return None,
    };
    let source = whole.get(12 + extra..)?.split(|&b| b == 0).next()?;
    Some((bus, core::str::from_utf8(source).ok()?))
}

/// La dirección de un `Memory32Fixed`, o 0.
fn memory(body: &[u8]) -> u32 {
    body.windows(12)
        .find(|w| w[0] == 0x86 && w[1..3] == [9, 0])
        .and_then(|w| u32_at(w, 4))
        .unwrap_or(0)
}

/// Lo que una tabla (DSDT o SSDT) declara sobre los buses serie.
pub fn scan(table: &[u8], mut found: impl FnMut(Found)) {
    let devices = devices(table);
    let mut body = Vec::new();
    for device in &devices {
        // Lo propio del dispositivo, sin sus hijos.
        body.clear();
        let mut at = device.start;
        for child in &devices {
            if child.start > at && child.end <= device.end {
                body.extend_from_slice(&table[at..child.start]);
                at = child.end;
            }
        }
        body.extend_from_slice(table.get(at..device.end).unwrap_or_default());

        let id = identifier(&body, b"_HID").unwrap_or_default();
        if CONTROLLERS.contains(&id.as_str()) {
            found(Found::Controller {
                id,
                name: device.name,
                base: memory(&body),
            });
            continue;
        }
        let hid = identifier(&body, b"_CID").is_some_and(|c| c.as_str() == "PNP0C50")
            || id.as_str() == "PNP0C50"
            || body.windows(7).any(|w| w == b"PNP0C50");
        // Un método puede repetir el mismo descriptor.
        let mut seen: Option<Bus> = None;
        for start in 0..body.len() {
            let Some((bus, controller)) = serial_bus(&body[start..]) else {
                continue;
            };
            if seen == Some(bus) {
                continue;
            }
            seen = Some(bus);
            found(Found::Peripheral(Peripheral {
                id,
                hid,
                bus,
                controller,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn package(op: &[u8], content: &[u8]) -> Vec<u8> {
        // Longitud en dos bytes, contándolos.
        let length = content.len() + 2;
        let mut out = op.to_vec();
        out.extend([0x40 | (length & 0x0F) as u8, (length >> 4) as u8]);
        out.extend(content);
        out
    }

    fn descriptor(kind: u8, data: &[u8], source: &str) -> Vec<u8> {
        let length = 9 + data.len() + source.len() + 1;
        let mut out = vec![0x8E, length as u8, 0, 2, 0, kind, 2, 0, 0, 1];
        out.extend([data.len() as u8, 0]);
        out.extend(data);
        out.extend(source.bytes());
        out.push(0);
        out
    }

    #[test]
    fn devices_on_both_buses() {
        let i2c = descriptor(1, &[0x80, 0x1A, 6, 0, 0x2C, 0], "\\_SB.I2C1");
        let mut panel = b"TPD0\x08_HID\x0dFTSC1000\0\x08_CID\x0dPNP0C50\0".to_vec();
        panel.extend(&i2c);
        let spi = descriptor(2, &[0, 0x12, 0x7A, 0, 8, 0, 0, 1, 0], "\\_SB.SPI1");
        let mut keyboard = b"SPIK\x08_HID\x0dAPP000D\0".to_vec();
        keyboard.extend(&spi);
        let mut bus = b"I2C1\x08_HID\x0d808622C1\0".to_vec();
        bus.extend([0x86, 9, 0, 1, 0, 0, 0xC0, 0x91, 0, 0x10, 0, 0]);
        bus.extend(package(&[0x5B, 0x82], &panel));
        let mut table = package(&[0x5B, 0x82], &bus);
        table.extend(package(&[0x5B, 0x82], &keyboard));

        let mut lines = Vec::new();
        scan(&table, |found| lines.push(alloc::format!("{found:?}")));
        assert_eq!(lines.len(), 3);
        let mut found = Vec::new();
        scan(&table, |f| {
            if let Found::Peripheral(p) = f {
                found.push((p.hid, p.bus));
            }
        });
        let touch = Bus::I2c {
            address: 0x2C,
            speed: 400_000,
        };
        let spi = Bus::Spi {
            select: 1,
            speed: 8_000_000,
        };
        assert_eq!(found, [(true, touch), (false, spi)]);
        assert!(lines[0].contains("base: 2445279232"), "{}", lines[0]);
        // Truncada en cualquier punto, no falla.
        for end in 0..table.len() {
            scan(&table[..end], |_| {});
        }
    }

    #[test]
    fn compressed_identifier() {
        let id = identifier(b"\x08_HID\x0c\x41\xd0\x0c\x50", b"_HID");
        assert_eq!(id.unwrap().as_str(), "PNP0C50");
    }
}
