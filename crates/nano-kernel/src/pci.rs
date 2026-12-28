//! Enumeración PCI. El acceso al espacio de configuración lo aporta la
//! plataforma, así que la lógica se prueba en el host.

use alloc::{format, string::String, vec::Vec};

pub trait ConfigSpace {
    /// Registro de 32 bits en `offset` (múltiplo de 4).
    fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub id: u16,
    pub class: u8,
    pub subclass: u8,
    pub interface: u8,
}

/// Recorre el bus 0 y los que cuelgan de puentes PCI, cada uno una vez.
/// Los números de bus ya los asignó el firmware.
pub fn scan(config: &mut impl ConfigSpace, mut visit: impl FnMut(Device)) {
    let mut seen = [false; 256];
    let mut pending = [0_u8; 256];
    let mut count = 1;
    seen[0] = true;
    let mut push = |bus: u8, pending: &mut [u8; 256], count: &mut usize| {
        if !core::mem::replace(&mut seen[bus as usize], true) {
            pending[*count] = bus;
            *count += 1;
        }
    };

    while count > 0 {
        count -= 1;
        let bus = pending[count];
        for device in 0..32 {
            let mut functions = 1;
            let mut function = 0;
            while function < functions {
                let identity = config.read(bus, device, function, 0);
                // Sin dispositivo, el bus devuelve todo unos.
                if identity as u16 != 0xFFFF {
                    let class = config.read(bus, device, function, 8);
                    let header = (config.read(bus, device, function, 0x0C) >> 16) as u8;
                    if function == 0 && header & 0x80 != 0 {
                        functions = 8;
                    }
                    let found = Device {
                        bus,
                        device,
                        function,
                        vendor: identity as u16,
                        id: (identity >> 16) as u16,
                        class: (class >> 24) as u8,
                        subclass: (class >> 16) as u8,
                        interface: (class >> 8) as u8,
                    };
                    if header & 0x7F == 1 {
                        let secondary = (config.read(bus, device, function, 0x18) >> 8) as u8;
                        push(secondary, &mut pending, &mut count);
                    }
                    visit(found);
                }
                function += 1;
            }
        }
    }
}

/// Dónde tiene `device` sus registros y qué línea de interrupción le puso el
/// firmware: `mem=0x… io=0x… irq=…`. Solo lee, así que no dice tamaños.
pub fn resources(config: &mut impl ConfigSpace, device: Device) -> String {
    let mut read = |at| config.read(device.bus, device.device, device.function, at);
    let mut out = String::new();
    // Un puente solo tiene dos BAR; en su sitio de las otras hay otra cosa.
    let count = if (read(0x0C) >> 16) & 0x7F == 0 { 6 } else { 2 };
    let mut index = 0;
    while index < count {
        let low = read(0x10 + index * 4);
        index += 1;
        if low & 1 != 0 {
            if low & !3 != 0 {
                out += &format!(" io={:#x}", low & !3);
            }
            continue;
        }
        let mut address = u64::from(low & !0xF);
        if low & 0b110 == 0b100 && index < count {
            address |= u64::from(read(0x10 + index * 4)) << 32;
            index += 1;
        }
        if address != 0 {
            out += &format!(" mem={address:#x}");
        }
    }
    let line = read(0x3C) & 0xFF;
    if line != 0 && line != 0xFF {
        out += &format!(" irq={line}");
    }
    out.trim_start().into()
}

/// Las ventanas de memoria de `device` (dirección y bytes). Para medirlas hay
/// que escribir en las BAR con la memoria desactivada; luego se dejan como
/// estaban.
pub fn windows<C: ConfigSpace>(
    config: &mut C,
    mut write: impl FnMut(&mut C, u8, u32),
    device: Device,
) -> Vec<(u64, u64)> {
    let read = |config: &mut C, at| config.read(device.bus, device.device, device.function, at);
    let mut found = Vec::new();
    // Los puentes no se tocan: detrás de ellos hay otros dispositivos.
    if (read(config, 0x0C) >> 16) & 0x7F != 0 {
        return found;
    }
    let command = read(config, 4) & 0xFFFF;
    write(config, 4, command & !0b10);
    let mut index = 0;
    while index < 6 {
        let offset = 0x10 + index * 4;
        index += 1;
        let low = read(config, offset);
        if low & 1 != 0 {
            continue;
        }
        let wide = low & 0b110 == 0b100 && index < 6;
        write(config, offset, u32::MAX);
        let mut mask = u64::from(read(config, offset) & !0xF) | 0xFFFF_FFFF_0000_0000;
        write(config, offset, low);
        let mut address = u64::from(low & !0xF);
        if wide {
            index += 1;
            let high = read(config, offset + 4);
            write(config, offset + 4, u32::MAX);
            mask = (u64::from(read(config, offset + 4)) << 32) | (mask & 0xFFFF_FFFF);
            write(config, offset + 4, high);
            address |= u64::from(high) << 32;
        }
        let size = (!mask).wrapping_add(1);
        if address != 0 && mask & 0xFFFF_FFFF != 0 && size != 0 {
            found.push((address, size));
        }
    }
    write(config, 4, command);
    found
}

/// Asigna direcciones a las BAR de memoria de `device`, para máquinas sin
/// firmware que lo haga. Deja la memoria del dispositivo sin activar; `false`
/// si no caben antes de `end`.
pub fn assign_bars<C: ConfigSpace>(
    config: &mut C,
    mut write: impl FnMut(&mut C, u8, u32),
    device: Device,
    next: &mut u64,
    end: u64,
) -> bool {
    let read = |config: &mut C, at| config.read(device.bus, device.device, device.function, at);
    // Los puentes (tipo 1) solo tienen dos BAR y no se tocan.
    if (read(config, 0x0C) >> 16) & 0x7F != 0 {
        return true;
    }
    let command = read(config, 4) & 0xFFFF;
    write(config, 4, command & !0b10);
    let mut index = 0;
    while index < 6 {
        let offset = 0x10 + index * 4;
        index += 1;
        let original = read(config, offset);
        if original & 1 != 0 {
            continue;
        }
        let wide = original & 0b110 == 0b100;
        write(config, offset, u32::MAX);
        let mut mask = u64::from(read(config, offset) & !0xF) | 0xFFFF_FFFF_0000_0000;
        if wide {
            index += 1;
            write(config, offset + 4, u32::MAX);
            let high = u64::from(read(config, offset + 4));
            mask = (high << 32) | (mask & 0xFFFF_FFFF);
        }
        // Sin bits de dirección, la BAR no existe.
        if mask & 0xFFFF_FFFF == 0 && (!wide || mask >> 32 == 0) {
            continue;
        }
        let size = (!mask).wrapping_add(1);
        let address = next.next_multiple_of(size.max(4096));
        if address.checked_add(size).is_none_or(|last| last > end) {
            return false;
        }
        write(config, offset, address as u32 | (original & 0xF));
        if wide {
            write(config, offset + 4, (address >> 32) as u32);
        }
        *next = address + size;
    }
    true
}

/// Dónde empieza la capacidad `id` en la configuración de `device`.
fn capability<C: ConfigSpace>(config: &mut C, device: Device, id: u8) -> Option<u8> {
    let (bus, slot, function) = (device.bus, device.device, device.function);
    // Estado, bit 4: hay lista de capacidades.
    if config.read(bus, slot, function, 4) & 1 << 20 == 0 {
        return None;
    }
    let mut at = config.read(bus, slot, function, 0x34) as u8 & !3;
    // Una lista con un bucle no lo es para siempre.
    for _ in 0..48 {
        if at < 0x40 {
            break;
        }
        let header = config.read(bus, slot, function, at);
        if header as u8 == id {
            return Some(at);
        }
        at = (header >> 8) as u8 & !3;
    }
    None
}

/// Deja que `device` escriba en memoria: un aviso por mensaje es eso.
fn master<C: ConfigSpace>(config: &mut C, write: &mut impl FnMut(&mut C, u8, u32), device: Device) {
    let command = config.read(device.bus, device.device, device.function, 4) & 0xFFFF;
    write(config, 4, command | 0b110);
}

/// Hace que `device` avise escribiendo `data` en `address` (MSI). `false` si no
/// sabe.
pub fn enable_msi<C: ConfigSpace>(
    config: &mut C,
    mut write: impl FnMut(&mut C, u8, u32),
    device: Device,
    address: u32,
    data: u16,
) -> bool {
    let Some(at) = capability(config, device, 0x05) else {
        return false;
    };
    let header = config.read(device.bus, device.device, device.function, at);
    let wide = header & 1 << 23 != 0;
    write(config, at + 4, address);
    if wide {
        write(config, at + 8, 0);
    }
    write(config, at + if wide { 12 } else { 8 }, u32::from(data));
    // Activada, con un solo vector.
    write(config, at, header & !(0x70 << 16) | 1 << 16);
    master(config, &mut write, device);
    true
}

/// La dirección física de la tabla MSI-X de `device`, si la tiene. Cada entrada
/// son cuatro dobles palabras: dirección baja y alta, dato y máscara.
pub fn msix_table<C: ConfigSpace>(config: &mut C, device: Device) -> Option<u64> {
    let at = capability(config, device, 0x11)?;
    let (bus, slot, function) = (device.bus, device.device, device.function);
    let table = config.read(bus, slot, function, at + 4);
    let bar = (table & 7) as u8;
    if bar > 5 {
        return None;
    }
    let low = config.read(bus, slot, function, 0x10 + bar * 4);
    if low & 1 != 0 {
        return None;
    }
    let high = if low & 0b110 == 0b100 && bar < 5 {
        config.read(bus, slot, function, 0x14 + bar * 4)
    } else {
        0
    };
    let base = u64::from(high) << 32 | u64::from(low & !0xF);
    (base != 0).then(|| base + u64::from(table & !7))
}

/// `device` avisa por mensaje: MSI o MSI-X activadas.
pub fn message_signalled<C: ConfigSpace>(config: &mut C, device: Device) -> bool {
    [(0x05, 1 << 16), (0x11, 1 << 31)]
        .iter()
        .any(|&(id, enabled)| {
            capability(config, device, id).is_some_and(|at| {
                config.read(device.bus, device.device, device.function, at) & enabled != 0
            })
        })
}

/// Activa MSI-X, una vez escrita la tabla.
pub fn enable_msix<C: ConfigSpace>(
    config: &mut C,
    mut write: impl FnMut(&mut C, u8, u32),
    device: Device,
) -> bool {
    let Some(at) = capability(config, device, 0x11) else {
        return false;
    };
    let header = config.read(device.bus, device.device, device.function, at);
    // Activada y sin la máscara general.
    write(config, at, header & !(1 << 30) | 1 << 31);
    master(config, &mut write, device);
    true
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_the_windows_and_leaves_them_as_they_were() {
        /// Una BAR de 64 bits de 16 KiB y otra de 32 bits de 256 bytes.
        struct Sized([u32; 16]);
        impl ConfigSpace for Sized {
            fn read(&mut self, _: u8, _: u8, _: u8, offset: u8) -> u32 {
                self.0[usize::from(offset / 4)]
            }
        }
        let mut registers = Sized([0; 16]);
        registers.0[1] = 0b110;
        registers.0[4] = 0xFEBF_0004;
        registers.0[6] = 0xC000_0000;
        let before = registers.0;
        let device = Device {
            bus: 0,
            device: 1,
            function: 0,
            vendor: 1,
            id: 2,
            class: 0,
            subclass: 0,
            interface: 0,
        };
        let write = |config: &mut Sized, offset: u8, value: u32| {
            let index = usize::from(offset / 4);
            config.0[index] = match (offset, value) {
                (0x10, u32::MAX) => !0x3FFF | 0b100,
                (0x14, u32::MAX) => u32::MAX,
                (0x18, u32::MAX) => !0xFF,
                (0x1C..=0x24, u32::MAX) => 0,
                _ => value,
            };
        };
        assert_eq!(
            windows(&mut registers, write, device),
            [(0xFEBF_0000, 0x4000), (0xC000_0000, 0x100)]
        );
        assert_eq!(registers.0, before);
    }

    #[test]
    fn reads_where_a_device_is() {
        struct Registers([u32; 16]);
        impl ConfigSpace for Registers {
            fn read(&mut self, _: u8, _: u8, _: u8, offset: u8) -> u32 {
                self.0[usize::from(offset / 4)]
            }
        }
        let mut registers = Registers([0; 16]);
        registers.0[4] = 0xC001;
        registers.0[5] = 0xFEBF_0004;
        registers.0[6] = 1;
        registers.0[15] = 0x0100 | 11;
        let device = Device {
            bus: 0,
            device: 1,
            function: 0,
            vendor: 1,
            id: 2,
            class: 0,
            subclass: 0,
            interface: 0,
        };
        assert_eq!(
            resources(&mut registers, device),
            "io=0xc000 mem=0x1febf0000 irq=11"
        );
    }

    /// Una BAR de 64 bits de 16 KiB en los índices 4 y 5.
    struct Bars([u32; 16]);

    impl ConfigSpace for Bars {
        fn read(&mut self, _: u8, _: u8, _: u8, offset: u8) -> u32 {
            self.0[usize::from(offset / 4)]
        }
    }

    #[test]
    fn assigns_a_wide_bar_inside_the_window() {
        let device = Device {
            bus: 0,
            device: 1,
            function: 0,
            vendor: 1,
            id: 1,
            class: 0,
            subclass: 0,
            interface: 0,
        };
        let write = |bars: &mut Bars, offset: u8, value: u32| {
            bars.0[usize::from(offset / 4)] = match offset {
                0x20 => (value & !0x3FFF) | 4,
                0x24 => value,
                4 => value,
                _ => 0,
            };
        };
        let mut bars = Bars([0; 16]);
        bars.0[8] = 4;
        let mut next = 0x1000_1000;
        assert!(assign_bars(
            &mut bars,
            write,
            device,
            &mut next,
            0x2000_0000
        ));
        assert_eq!((bars.0[8], bars.0[9]), (0x1000_4004, 0));
        assert_eq!(next, 0x1000_8000);
        let full = next;
        assert!(!assign_bars(&mut bars, write, device, &mut next, full));
    }

    /// (bus, dispositivo, función, tipo de cabecera, bus secundario)
    struct Fake(&'static [(u8, u8, u8, u8, u8)]);

    impl ConfigSpace for Fake {
        fn read(&mut self, bus: u8, device: u8, function: u8, offset: u8) -> u32 {
            let Some(&(.., header, secondary)) = self
                .0
                .iter()
                .find(|d| (d.0, d.1, d.2) == (bus, device, function))
            else {
                return u32::MAX;
            };
            match offset {
                0 => 0x1234_8086,
                8 => 0x0601_0200,
                0x0C => u32::from(header) << 16,
                0x18 => u32::from(secondary) << 8,
                _ => 0,
            }
        }
    }

    fn found(topology: &'static [(u8, u8, u8, u8, u8)]) -> Vec<(u8, u8, u8)> {
        let mut list = Vec::new();
        scan(&mut Fake(topology), |d| {
            list.push((d.bus, d.device, d.function))
        });
        list.sort_unstable();
        list
    }

    #[test]
    fn follows_bridges_and_multifunction_devices() {
        let topology = &[
            (0, 0, 0, 0, 0),
            (0, 1, 0, 1, 1), // puente al bus 1
            (0, 2, 0, 0x80, 0),
            (0, 2, 3, 0, 0),
            (0, 3, 3, 0, 0), // sin función 0: no existe
            (1, 0, 0, 1, 0), // puente sin configurar: no vuelve al bus 0
            (2, 0, 0, 0, 0), // bus sin puente: inalcanzable
        ];
        assert_eq!(
            found(topology),
            [(0, 0, 0), (0, 1, 0), (0, 2, 0), (0, 2, 3), (1, 0, 0)]
        );
    }

    #[test]
    fn decodes_identity_and_class() {
        let mut list = Vec::new();
        scan(&mut Fake(&[(0, 0, 0, 0, 0)]), |d| list.push(d));
        let device = list[0];
        assert_eq!((device.vendor, device.id), (0x8086, 0x1234));
        assert_eq!((device.class, device.subclass, device.interface), (6, 1, 2));
    }
}
