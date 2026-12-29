//! Maestro I2C DesignWare (el de Intel LPSS y AMD) y HID sobre I2C, por sondeo.
//! Todo acceso a registros pasa por [`Registers`], así que se prueba contra un
//! controlador simulado. No confía en el dispositivo.

use crate::hidkbd::Keys;
use crate::tablet::Tablet;

pub trait Registers {
    fn read(&mut self, at: u32) -> u32;
    fn write(&mut self, at: u32, value: u32);
}

const CON: u32 = 0x00;
const TAR: u32 = 0x04;
const DATA_CMD: u32 = 0x10;
const FS_HCNT: u32 = 0x1C;
const FS_LCNT: u32 = 0x20;
const INTR_MASK: u32 = 0x30;
const RAW_INTR: u32 = 0x34;
const CLR_TX_ABRT: u32 = 0x54;
const ENABLE: u32 = 0x6C;
const STATUS: u32 = 0x70;
const ENABLE_STATUS: u32 = 0x9C;
const COMP_TYPE: u32 = 0xFC;
/// Valor de `COMP_TYPE` en todos los DesignWare.
pub const COMPONENT: u32 = 0x4457_0140;

const READ: u32 = 1 << 8;
const STOP: u32 = 1 << 9;
const RESTART: u32 = 1 << 10;
/// Vueltas de sondeo antes de dar una transferencia por perdida.
const SPINS: u32 = 200_000;

/// Deja el controlador como maestro rápido. `false` si no es un DesignWare.
pub fn start(r: &mut impl Registers) -> bool {
    if r.read(COMP_TYPE) != COMPONENT {
        return false;
    }
    if !enable(r, false) {
        return false;
    }
    // Se respetan los tiempos del firmware; si no los puso, unos holgados.
    if r.read(FS_HCNT) == 0 {
        r.write(FS_HCNT, 128);
        r.write(FS_LCNT, 192);
    }
    r.write(INTR_MASK, 0);
    // Maestro, 400 kHz, con reinicio y sin parte esclava.
    r.write(CON, 0x65);
    true
}

fn enable(r: &mut impl Registers, on: bool) -> bool {
    r.write(ENABLE, u32::from(on));
    (0..SPINS).any(|_| r.read(ENABLE_STATUS) & 1 == u32::from(on))
}

/// Escribe `out` y después lee `input` del dispositivo `address`.
pub fn transfer(r: &mut impl Registers, address: u16, out: &[u8], input: &mut [u8]) -> bool {
    if !enable(r, false) {
        return false;
    }
    r.write(TAR, u32::from(address & 0x7F));
    if !enable(r, true) {
        return false;
    }
    let total = out.len() + input.len();
    let (mut sent, mut received, mut idle) = (0, 0, 0);
    while (sent < total || received < input.len()) && idle < SPINS {
        idle += 1;
        if r.read(RAW_INTR) & 1 << 6 != 0 {
            // Nadie responde en esa dirección, o se rechazó un byte.
            r.read(CLR_TX_ABRT);
            break;
        }
        let status = r.read(STATUS);
        // Sin pedir más lecturas de las que caben sin recoger.
        if sent < total && status & 2 != 0 && sent < out.len() + received + 8 {
            let mut command = match out.get(sent) {
                Some(&byte) => u32::from(byte),
                None if sent == out.len() && sent != 0 => READ | RESTART,
                None => READ,
            };
            if sent + 1 == total {
                command |= STOP;
            }
            r.write(DATA_CMD, command);
            sent += 1;
            idle = 0;
        }
        if received < input.len() && status & 8 != 0 {
            input[received] = r.read(DATA_CMD) as u8;
            received += 1;
            idle = 0;
        }
    }
    let complete = sent == total && received == input.len();
    // La escritura aún puede estar saliendo.
    let quiet = (0..SPINS).any(|_| r.read(STATUS) & 1 << 5 == 0);
    let aborted = r.read(RAW_INTR) & 1 << 6 != 0;
    r.read(CLR_TX_ABRT);
    enable(r, false);
    complete && quiet && !aborted
}

enum Kind {
    Keyboard(Keys),
    Pointer(Tablet),
}

/// Enciende un acelerómetro Kionix (KXCJ9, KXTJ2) a ±2 g y 12 bits. La primera
/// muestra tarda unos 20 ms.
pub fn accelerometer_start(r: &mut impl Registers, address: u16) -> bool {
    // CTRL_REG1: parado para configurar; luego en marcha y alta resolución.
    transfer(r, address, &[0x1B, 0x00], &mut []) && transfer(r, address, &[0x1B, 0xC0], &mut [])
}

/// La aceleración en los tres ejes; 1 g son 1024.
pub fn acceleration(r: &mut impl Registers, address: u16) -> Option<[i16; 3]> {
    let mut data = [0_u8; 6];
    if !transfer(r, address, &[0x06], &mut data) {
        return None;
    }
    Some(core::array::from_fn(|axis| {
        i16::from_le_bytes([data[axis * 2], data[axis * 2 + 1]]) >> 4
    }))
}

/// Un teclado o puntero HID sobre I2C ya preparado.
pub struct Device {
    pub address: u16,
    input: u16,
    length: usize,
    kind: Kind,
}

/// Lo que trae un informe.
#[derive(Debug, PartialEq, Eq)]
pub enum Report {
    /// En formato de arranque.
    Keys([u8; 8]),
    Pointer(nano_abi::input::Event),
}

impl Device {
    pub fn is_keyboard(&self) -> bool {
        matches!(self.kind, Kind::Keyboard(_))
    }

    /// Lee los descriptores de `address`. El registro del primero lo dice un
    /// método de ACPI que no se ejecuta: se prueban los habituales y se valida.
    pub fn open(r: &mut impl Registers, address: u16) -> Option<Self> {
        let mut head = [0_u8; 30];
        let found = [0x0001_u16, 0x0020, 0x0000, 0x0030, 0x0021]
            .into_iter()
            .any(|register| {
                transfer(r, address, &register.to_le_bytes(), &mut head)
                    && head[..4] == [30, 0, 0, 1]
            });
        if !found {
            return None;
        }
        let word = |at: usize| u16::from_le_bytes([head[at], head[at + 1]]);
        let (size, report, input) = (word(4), word(6), word(8));
        let (length, command) = (usize::from(word(10)), word(16));
        if !(1..=4096).contains(&size) || !(3..=256).contains(&length) {
            return None;
        }
        let [low, high] = command.to_le_bytes();
        // Encender (SET_POWER) y dejar el modo de informes por defecto.
        if !transfer(r, address, &[low, high, 0, 0x08], &mut []) {
            return None;
        }
        // RESET, que la norma exige al arrancar. Termina cuando el registro de
        // entrada da longitud cero; si no llega, se sigue igualmente.
        if !transfer(r, address, &[low, high, 0, 0x01], &mut []) {
            return None;
        }
        let mut answer = [0xFF_u8; 2];
        for _ in 0..100 {
            if transfer(r, address, &input.to_le_bytes(), &mut answer) && answer == [0, 0] {
                break;
            }
        }
        let mut descriptor = alloc::vec![0; usize::from(size)];
        if !transfer(r, address, &report.to_le_bytes(), &mut descriptor) {
            return None;
        }
        let kind = match Tablet::parse(&descriptor) {
            Some(pointer) => Kind::Pointer(pointer),
            None => Kind::Keyboard(Keys::parse(&descriptor)?),
        };
        Some(Self {
            address,
            input,
            length,
            kind,
        })
    }

    /// El informe pendiente, si lo hay.
    pub fn poll(&self, r: &mut impl Registers) -> Option<Report> {
        let mut data = alloc::vec![0; self.length];
        // Sin línea de interrupción: se pide el registro de entrada.
        if !transfer(r, self.address, &self.input.to_le_bytes(), &mut data) {
            return None;
        }
        let length = usize::from(u16::from_le_bytes([data[0], data[1]]));
        let report = data.get(2..length)?;
        match &self.kind {
            Kind::Keyboard(keys) => keys.boot(report).map(Report::Keys),
            Kind::Pointer(tablet) => tablet.event(report).map(Report::Pointer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::VecDeque;
    use alloc::vec::Vec;

    const REPORT: &[u8] = &[0x05, 0x07, 0x19, 0, 0x29, 0x65, 0x75, 8, 0x95, 6, 0x81, 0];

    /// Un DesignWare con un teclado HID en la dirección 0x2C.
    #[derive(Default)]
    struct Fake {
        enabled: u32,
        target: u32,
        written: Vec<u8>,
        register: u16,
        answer: VecDeque<u8>,
        aborted: bool,
        powered: bool,
    }

    impl Fake {
        fn content(&self) -> Vec<u8> {
            match self.register {
                1 => {
                    let mut head = alloc::vec![0; 30];
                    for (at, value) in [
                        (0, 30),
                        (2, 0x100),
                        (4, REPORT.len() as u16),
                        (6, 2),
                        (8, 3),
                        (10, 10),
                        (16, 5),
                    ] {
                        head[at..at + 2].copy_from_slice(&u16::to_le_bytes(value));
                    }
                    head
                }
                2 => REPORT.to_vec(),
                // Eje Y a 1 g.
                6 => alloc::vec![0, 0, 0, 0x40, 0, 0],
                // Longitud y la tecla «a».
                3 => alloc::vec![8, 0, 4, 0, 0, 0, 0, 0],
                _ => Vec::new(),
            }
        }
    }

    impl Registers for Fake {
        fn read(&mut self, at: u32) -> u32 {
            match at {
                COMP_TYPE => COMPONENT,
                ENABLE_STATUS => self.enabled,
                STATUS => 2 | u32::from(!self.answer.is_empty()) << 3,
                RAW_INTR => u32::from(self.aborted) << 6,
                CLR_TX_ABRT => {
                    self.aborted = false;
                    0
                }
                DATA_CMD => u32::from(self.answer.pop_front().unwrap_or(0)),
                _ => 0,
            }
        }

        fn write(&mut self, at: u32, value: u32) {
            match at {
                ENABLE => {
                    self.enabled = value;
                    self.written.clear();
                    self.answer.clear();
                }
                TAR => self.target = value,
                DATA_CMD if self.target != 0x2C => self.aborted = true,
                DATA_CMD => {
                    if value & READ == 0 {
                        self.written.push(value as u8);
                    } else if value & RESTART != 0 {
                        let high = self.written.get(1).copied().unwrap_or(0);
                        self.register = u16::from_le_bytes([self.written[0], high]);
                        self.answer = self.content().into();
                        self.answer.resize(4096, 0);
                    }
                    if value & STOP != 0 && value & READ == 0 {
                        self.powered |= self.written == [5, 0, 0, 8];
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn accelerometer_axes() {
        let mut fake = Fake::default();
        assert!(start(&mut fake));
        assert!(accelerometer_start(&mut fake, 0x2C));
        assert_eq!(acceleration(&mut fake, 0x2C), Some([0, 1024, 0]));
        assert_eq!(acceleration(&mut fake, 0x15), None);
    }

    #[test]
    fn keyboard_over_i2c() {
        let mut fake = Fake::default();
        assert!(start(&mut fake));
        assert!(Device::open(&mut fake, 0x15).is_none());
        let device = Device::open(&mut fake, 0x2C).unwrap();
        assert!(device.is_keyboard() && fake.powered);
        assert_eq!(
            device.poll(&mut fake),
            Some(Report::Keys([0, 0, 4, 0, 0, 0, 0, 0]))
        );
    }
}
