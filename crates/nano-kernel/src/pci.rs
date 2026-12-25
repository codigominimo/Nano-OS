//! Enumeración PCI. El acceso al espacio de configuración lo aporta la
//! plataforma, así que la lógica se prueba en el host.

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

#[cfg(test)]
mod tests {
    use super::*;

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
