//! Dónde están los registros de un dispositivo virtio moderno sobre PCI, según
//! sus capacidades. El dispositivo no es de fiar: se acota todo.

use crate::pci::{ConfigSpace, Device};

const VENDOR_CAPABILITY: u8 = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// Dirección física.
    pub address: u64,
    pub length: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    pub common: Window,
    pub notify: Window,
    pub notify_multiplier: u32,
    /// Estado de la interrupción: leerlo la retira.
    pub isr: Option<Window>,
    /// Configuración propia del tipo de dispositivo, si la tiene.
    pub device: Option<Window>,
}

/// Dirección de un BAR de memoria ya asignado por el firmware.
fn memory_bar(config: &mut impl ConfigSpace, d: Device, index: u8) -> Option<u64> {
    if index > 5 {
        return None;
    }
    let mut read = |offset| config.read(d.bus, d.device, d.function, offset);
    let low = read(0x10 + 4 * index);
    if low & 1 != 0 {
        return None; // E/S por puertos
    }
    let high = match (low >> 1) & 3 {
        2 if index < 5 => read(0x14 + 4 * index),
        0 => 0,
        _ => return None,
    };
    let address = (u64::from(high) << 32) | u64::from(low & !0xF);
    (address != 0).then_some(address)
}

fn window(config: &mut impl ConfigSpace, d: Device, capability: u8) -> Option<Window> {
    let mut read = |offset| config.read(d.bus, d.device, d.function, offset);
    let bar = read(capability + 4) as u8;
    let offset = read(capability + 8);
    let length = read(capability + 12);
    let address = memory_bar(config, d, bar)?.checked_add(u64::from(offset))?;
    Some(Window { address, length })
}

/// `None` si el dispositivo no ofrece la interfaz moderna completa.
pub fn layout(config: &mut impl ConfigSpace, d: Device) -> Option<Layout> {
    let mut read = |offset| config.read(d.bus, d.device, d.function, offset);
    // Bit 4 del registro de estado: hay lista de capacidades.
    if read(0x04) & (1 << 20) == 0 {
        return None;
    }
    let mut at = read(0x34) as u8 & 0xFC;
    let (mut common, mut notify, mut isr, mut device) = (None, None, None, None);
    // El límite corta las listas circulares.
    for _ in 0..48 {
        // Una capacidad virtio ocupa hasta 20 bytes.
        if !(0x40..=0xEC).contains(&at) {
            break;
        }
        let header = config.read(d.bus, d.device, d.function, at);
        let [id, next, _, kind] = header.to_le_bytes();
        match (id, kind) {
            (VENDOR_CAPABILITY, 1) if common.is_none() => common = window(config, d, at),
            (VENDOR_CAPABILITY, 2) if notify.is_none() => {
                let multiplier = config.read(d.bus, d.device, d.function, at + 16);
                notify = window(config, d, at).map(|w| (w, multiplier));
            }
            (VENDOR_CAPABILITY, 3) if isr.is_none() => isr = window(config, d, at),
            (VENDOR_CAPABILITY, 4) if device.is_none() => device = window(config, d, at),
            _ => {}
        }
        at = next & 0xFC;
    }
    let (notify, notify_multiplier) = notify?;
    Some(Layout {
        common: common?,
        notify,
        notify_multiplier,
        isr,
        device,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake([u32; 64]);

    impl ConfigSpace for Fake {
        fn read(&mut self, _: u8, _: u8, _: u8, offset: u8) -> u32 {
            self.0[offset as usize / 4]
        }
    }

    const DEVICE: Device = Device {
        bus: 0,
        device: 4,
        function: 0,
        vendor: 0x1AF4,
        id: 0x1044,
        class: 0,
        subclass: 0,
        interface: 0,
    };

    fn modern() -> Fake {
        let mut space = [0; 64];
        space[1] = 1 << 20; // registro 0x04
        space[0x34 / 4] = 0x40;
        space[0x20 / 4] = 0x0000_000C; // BAR4 de 64 bits
        space[0x24 / 4] = 0x8;
        // común en 0x40, notificación en 0x50
        space[0x40 / 4] = u32::from_le_bytes([9, 0x50, 16, 1]);
        space[0x44 / 4] = 4;
        space[0x4C / 4] = 0x38;
        space[0x50 / 4] = u32::from_le_bytes([9, 0, 20, 2]);
        space[0x54 / 4] = 4;
        space[0x58 / 4] = 0x3000;
        space[0x5C / 4] = 0x1000;
        space[0x60 / 4] = 4;
        Fake(space)
    }

    #[test]
    fn finds_windows_in_a_64_bit_bar() {
        let found = layout(&mut modern(), DEVICE).unwrap();
        assert_eq!(
            found.common,
            Window {
                address: 0x8_0000_0000,
                length: 0x38
            }
        );
        assert_eq!(found.notify.address, 0x8_0000_3000);
        assert_eq!(found.notify_multiplier, 4);
    }

    #[test]
    fn rejects_legacy_devices_port_bars_and_loops() {
        let mut none = modern();
        none.0[1] = 0;
        assert_eq!(layout(&mut none, DEVICE), None);

        let mut ports = modern();
        ports.0[0x20 / 4] = 0xC001;
        assert_eq!(layout(&mut ports, DEVICE), None);

        let mut looped = modern();
        looped.0[0x50 / 4] = u32::from_le_bytes([5, 0x50, 0, 0]);
        assert_eq!(layout(&mut looped, DEVICE), None);
    }
}
