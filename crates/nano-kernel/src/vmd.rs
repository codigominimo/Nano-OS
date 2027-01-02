//! Intel VMD: los discos NVMe y SATA quedan detrás de un dispositivo cuya BAR 0
//! es una ventana de configuración PCIe, 1 MiB por bus.

use alloc::vec::Vec;

/// Si el dispositivo `vendor:id` es un controlador VMD.
pub fn is_controller(vendor: u16, id: u16) -> bool {
    const IDS: [u16; 9] = [
        0x201D, 0x28C0, 0x467F, 0x4C3D, 0xA77F, 0x7D0B, 0xAD0B, 0x9A0B, 0xB06F,
    ];
    vendor == 0x8086 && IDS.contains(&id)
}

/// Un disco detrás de la ventana.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Child {
    /// Dónde está su configuración dentro de la ventana.
    pub offset: u64,
    pub vendor: u16,
    pub id: u16,
    pub class: u8,
    pub subclass: u8,
    pub interface: u8,
}

/// Los controladores NVMe y SATA que asoman por una ventana de `size` bytes.
/// Los buses y las BAR los deja asignados el firmware.
pub fn children(size: u64, read: impl Fn(u64) -> u32) -> Vec<Child> {
    let mut found = Vec::new();
    for slot in 0..(size >> 15).min(256 * 32) {
        for function in 0..8 {
            let offset = slot << 15 | function << 12;
            let ids = read(offset);
            if ids as u16 == u16::MAX || ids == 0 {
                if function == 0 {
                    break;
                }
                continue;
            }
            let [_, interface, subclass, class] = read(offset + 8).to_le_bytes();
            if class == 0x01 && matches!(subclass, 0x06 | 0x08) {
                found.push(Child {
                    offset,
                    vendor: ids as u16,
                    id: (ids >> 16) as u16,
                    class,
                    subclass,
                    interface,
                });
            }
            let multiple = read(offset + 0x0C) & 0x0080_0000 != 0;
            if function == 0 && !multiple {
                break;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_disks_behind_the_window() {
        // Bus 1, dispositivo 0: un NVMe.
        let read = |at: u64| match at {
            0x10_0000 => 0x5009_15B7,
            0x10_0008 => 0x0108_0201,
            0x10_000C => 0,
            _ => u32::MAX,
        };
        let found = children(2 << 20, read);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].offset, found[0].subclass), (0x10_0000, 0x08));
        assert!(children(1 << 20, read).is_empty());
        assert!(is_controller(0x8086, 0x9A0B) && !is_controller(0x8086, 0x2822));
    }
}
