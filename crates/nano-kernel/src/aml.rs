//! Dispositivos I2C y SPI, y ranuras SD y eMMC, que declaran las tablas ACPI. No es un intérprete de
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

/// Controladores SDHCI que no salen en PCI: Bay Trail, Cherry Trail y Apollo
/// Lake en modo ACPI.
const STORAGE: [&str; 4] = ["80860F14", "80860F16", "INT33BB", "PNP0D40"];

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
    /// Una ranura SD o eMMC, con `base` y `stored` como en `Controller`.
    Storage {
        id: Id,
        name: &'a str,
        base: u32,
        stored: Option<u64>,
    },
    /// Un controlador de bus; `base` es 0 si la tabla no la trae fija.
    Controller {
        id: Id,
        name: &'a str,
        base: u32,
        /// Si ase la rellena el firmware al ejecutar _CRS, la dirección
        /// física de los 4 bytes de donde la copia.
        stored: Option<u64>,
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

/// Un entero constante y lo que ocupa.
fn constant(data: &[u8]) -> Option<(u64, usize)> {
    let width = match *data.first()? {
        0x00 => return Some((0, 1)),
        0x01 => return Some((1, 1)),
        0x0A => 1,
        0x0B => 2,
        0x0C => 4,
        0x0E => 8,
        _ => return None,
    };
    let bytes = data.get(1..1 + width)?;
    let value = bytes.iter().rev().fold(0, |v, &b| v << 8 | u64::from(b));
    Some((value, 1 + width))
}

/// Sigue la forma en que el firmware de referencia de Intel rellena la base:
/// `CreateDWordField(RBUF, n, X)` sobre el `Memory32Fixed` de `RBUF`, y
/// `X = Y`, con `Y` un campo de una región de memoria de dirección fija. No
/// ejecuta AML.
fn stored_base(table: &[u8], body: &[u8]) -> Option<u64> {
    for at in 0..body.len() {
        // `Name (buffer, Buffer (n) {...})`.
        let Some([0x08, a, b, c, d, 0x11, rest @ ..]) = body.get(at..) else {
            continue;
        };
        let buffer = [*a, *b, *c, *d];
        let (_, used) = package_length(rest)?;
        let Some((_, taken)) = rest.get(used..).and_then(constant) else {
            continue;
        };
        let data = rest.get(used + taken..)?;
        let Some(descriptor) = data.windows(3).position(|w| w == [0x86, 9, 0]) else {
            continue;
        };
        let field = body.windows(5).enumerate().find_map(|(i, w)| {
            if w[0] != 0x8A || w[1..] != buffer {
                return None;
            }
            let (offset, taken) = constant(body.get(i + 5..)?)?;
            (offset == descriptor as u64 + 4)
                .then(|| body.get(i + 5 + taken..)?.first_chunk::<4>().copied())?
        })?;
        // `Store (origen, campo)`.
        let source = (0..body.len()).find_map(|i| {
            if body[i] != 0x70 {
                return None;
            }
            let (source, taken) = name(body.get(i + 1..)?)?;
            body.get(i + 1 + taken..)?
                .starts_with(&field)
                .then_some(source)
        })?;
        return field_address(table, source.as_bytes());
    }
    None
}

/// La dirección física del campo `wanted`, si cae en un byte entero de una
/// región `SystemMemory` de dirección constante.
fn field_address(table: &[u8], wanted: &[u8]) -> Option<u64> {
    for at in 0..table.len() {
        // `Field (región, ...) { ... }`.
        let Some([0x5B, 0x81, rest @ ..]) = table.get(at..) else {
            continue;
        };
        let Some((length, used)) = package_length(rest) else {
            continue;
        };
        let Some(content) = rest.get(used..length) else {
            continue;
        };
        let Some((region, taken)) = name(content) else {
            continue;
        };
        let (mut cursor, mut bits) = (taken + 1, 0_u64);
        while let Some(&lead) = content.get(cursor) {
            match lead {
                0x00 => {
                    let Some((size, used)) = content.get(cursor + 1..).and_then(package_length)
                    else {
                        break;
                    };
                    bits += size as u64;
                    cursor += 1 + used;
                }
                0x01 => cursor += 3,
                b'A'..=b'Z' | b'_' => {
                    let Some((size, used)) = content.get(cursor + 4..).and_then(package_length)
                    else {
                        break;
                    };
                    if content.get(cursor..cursor + 4) == Some(wanted) {
                        let start = region_address(table, region.as_bytes())?;
                        return (bits % 8 == 0 && size == 32).then(|| start + bits / 8);
                    }
                    bits += size as u64;
                    cursor += 4 + used;
                }
                _ => break,
            }
        }
    }
    None
}

fn region_address(table: &[u8], wanted: &[u8]) -> Option<u64> {
    (0..table.len()).find_map(|at| {
        let [0x5B, 0x80, rest @ ..] = table.get(at..)? else {
            return None;
        };
        let (region, taken) = name(rest)?;
        if region.as_bytes() != wanted || rest.get(taken) != Some(&0) {
            return None;
        }
        constant(rest.get(taken + 1..)?).map(|(address, _)| address)
    })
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
                stored: if memory(&body) == 0 {
                    stored_base(table, &body)
                } else {
                    None
                },
            });
            continue;
        }
        let compatible = identifier(&body, b"_CID").unwrap_or_default();
        if STORAGE.contains(&id.as_str()) || compatible.as_str() == "PNP0D40" {
            let base = memory(&body);
            found(Found::Storage {
                id,
                name: device.name,
                base,
                stored: (base == 0).then(|| stored_base(table, &body)).flatten(),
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
    fn base_filled_by_firmware() {
        // OperationRegion (GNVS, SystemMemory, 0x7A000000, 0x100).
        let mut table = b"\x5b\x80GNVS\0\x0c\0\0\0\x7a\x0b\0\x01".to_vec();
        // Field (GNVS) { OTRO, 32, , 8, , 24, I10A, 32 }.
        table.extend(package(
            &[0x5B, 0x81],
            b"GNVS\0OTRO\x20\x00\x08\x00\x18I10A\x20",
        ));
        let mut bus = b"I2C1\x08_HID\x0d808622C1\0\x08RBUF\x11\x11\x0a\x0e".to_vec();
        bus.extend([0x86, 9, 0, 1, 0, 0, 0, 0, 0, 0x10, 0, 0, 0x79, 0]);
        bus.extend(b"\x8aRBUF\x0a\x04B0BA\x70I10AB0BA");
        table.extend(package(&[0x5B, 0x82], &bus));
        let mut stored = None;
        scan(&table, |f| {
            if let Found::Controller { stored: s, .. } = f {
                stored = s;
            }
        });
        assert_eq!(stored, Some(0x7A00_0008));
        for end in 0..table.len() {
            scan(&table[..end], |_| {});
        }
    }

    #[test]
    fn storage_outside_pci() {
        let mut slot = b"SDHA\x08_HID\x0d80860F14\0\x08_CID\x0dPNP0D40\0".to_vec();
        slot.extend([0x86, 9, 0, 1, 0, 0x60, 0x90, 0x90, 0, 0x10, 0, 0]);
        let table = package(&[0x5B, 0x82], &slot);
        let mut bases = Vec::new();
        scan(&table, |f| {
            if let Found::Storage { base, .. } = f {
                bases.push(base);
            }
        });
        assert_eq!(bases, [0x9090_6000]);
    }

    #[test]
    fn compressed_identifier() {
        let id = identifier(b"\x08_HID\x0c\x41\xd0\x0c\x50", b"_HID");
        assert_eq!(id.unwrap().as_str(), "PNP0C50");
    }
}
