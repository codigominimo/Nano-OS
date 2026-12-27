//! Enumeración USB de teclados, ratones y concentradores, común a los
//! controladores anteriores a xHCI. No confía en el dispositivo.

use crate::hidkbd::Keys;
use crate::tablet::Tablet;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed {
    Low,
    Full,
    High,
}

/// A quién se habla.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub address: u8,
    pub speed: Speed,
    /// Tamaño del paquete del punto de acceso 0.
    pub packet: u16,
    /// Concentrador de alta velocidad y puerto que traducen para él.
    pub translator: Option<(u8, u8)>,
}

/// Lo que cada controlador sabe hacer.
pub trait Host {
    /// Transferencia de control; los datos van en el sentido que dice `setup`.
    fn control(&mut self, target: &Target, setup: [u8; 8], data: &mut [u8]) -> bool;
    /// Empieza a pedir informes a un punto de interrupción.
    fn interrupt(&mut self, target: &Target, endpoint: u8, packet: u16) -> Option<usize>;
    /// El informe recibido desde la última vez, si lo hay.
    fn poll(&mut self, id: usize, out: &mut [u8]) -> Option<usize>;
    fn delay(&mut self, ms: u64);
}

pub enum Kind {
    Keyboard,
    Mouse,
    /// Teclado sin protocolo de arranque.
    Report(Keys),
    Tablet(Tablet),
}

pub struct Input {
    pub id: usize,
    pub kind: Kind,
}

pub fn setup(kind: u8, request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    let [a, b] = value.to_le_bytes();
    let [c, d] = index.to_le_bytes();
    let [e, f] = length.to_le_bytes();
    [kind, request, a, b, c, d, e, f]
}

fn get(host: &mut impl Host, target: &Target, value: u16, data: &mut [u8]) -> bool {
    let request = setup(0x80, 6, value, 0, data.len() as u16);
    host.control(target, request, data)
}

/// Interfaces HID: número, subclase, protocolo, longitud del descriptor de
/// informe, punto de interrupción de entrada y su paquete.
fn interfaces(configuration: &[u8]) -> Vec<(u8, u8, u8, u16, u8, u16)> {
    let mut found = Vec::new();
    let (mut current, mut described) = (None, 0);
    let mut rest = configuration;
    while let [length, kind, ..] = *rest {
        let length = usize::from(length);
        if length < 2 || length > rest.len() {
            break;
        }
        let item = &rest[..length];
        match kind {
            4 if length >= 9 => {
                current = (item[5] == 3).then_some((item[2], item[6], item[7]));
                described = 0;
            }
            0x21 if length >= 9 => described = u16::from_le_bytes([item[7], item[8]]),
            5 if length >= 7 && item[2] & 0x80 != 0 && item[3] & 3 == 3 => {
                if let Some((number, subclass, protocol)) = current.take() {
                    let packet = u16::from_le_bytes([item[4], item[5]]) & 0x7FF;
                    found.push((number, subclass, protocol, described, item[2] & 0xF, packet));
                }
            }
            _ => {}
        }
        rest = &rest[length..];
    }
    found
}

/// Da dirección al dispositivo recién reiniciado (responde en la 0) y prepara
/// lo que tenga; si es un concentrador, sigue por sus puertos.
pub fn attach<H: Host>(
    host: &mut H,
    speed: Speed,
    translator: Option<(u8, u8)>,
    next: &mut u8,
    depth: u8,
    found: &mut Vec<Input>,
) -> Option<()> {
    let mut target = Target {
        address: 0,
        speed,
        packet: 8,
        translator,
    };
    let mut head = [0; 8];
    get(host, &target, 0x0100, &mut head).then_some(())?;
    target.packet = u16::from(head[7]).max(8);
    let address = *next;
    (address < 128).then_some(())?;
    host.control(&target, setup(0, 5, u16::from(address), 0, 0), &mut [])
        .then_some(())?;
    *next += 1;
    host.delay(10);
    target.address = address;

    let mut header = [0; 9];
    get(host, &target, 0x0200, &mut header).then_some(())?;
    let total = usize::from(u16::from_le_bytes([header[2], header[3]])).clamp(9, 1024);
    let mut configuration = alloc::vec![0; total];
    get(host, &target, 0x0200, &mut configuration).then_some(())?;
    let value = u16::from(header[5]);
    host.control(&target, setup(0, 9, value, 0, 0), &mut [])
        .then_some(())?;

    if head[4] == 9 {
        if depth < 5 {
            hub(host, &target, next, depth, found);
        }
        return Some(());
    }
    for (number, subclass, protocol, described, endpoint, packet) in interfaces(&configuration) {
        let number = u16::from(number);
        let kind = match (subclass, protocol) {
            (1, 1 | 2) => {
                // Protocolo de arranque: informes de forma conocida.
                if !host.control(&target, setup(0x21, 0x0B, 0, number, 0), &mut []) {
                    continue;
                }
                if protocol == 1 {
                    Kind::Keyboard
                } else {
                    Kind::Mouse
                }
            }
            _ => {
                let mut report = alloc::vec![0; usize::from(described.clamp(1, 1024))];
                let request = setup(0x81, 6, 0x2200, number, report.len() as u16);
                if !host.control(&target, request, &mut report) {
                    continue;
                }
                match (Tablet::parse(&report), Keys::parse(&report)) {
                    (Some(tablet), _) => Kind::Tablet(tablet),
                    (None, Some(keys)) => Kind::Report(keys),
                    _ => continue,
                }
            }
        };
        if let Some(id) = host.interrupt(&target, endpoint, packet.clamp(1, 64)) {
            found.push(Input { id, kind });
        }
    }
    Some(())
}

fn hub<H: Host>(
    host: &mut H,
    target: &Target,
    next: &mut u8,
    depth: u8,
    found: &mut Vec<Input>,
) -> Option<()> {
    const POWER: u16 = 8;
    const RESET: u16 = 4;
    const RESET_DONE: u16 = 20;
    let mut descriptor = [0; 8];
    host.control(target, setup(0xA0, 6, 0x2900, 0, 8), &mut descriptor)
        .then_some(())?;
    let ports = u16::from(descriptor[2]).min(15);
    for port in 1..=ports {
        host.control(target, setup(0x23, 3, POWER, port, 0), &mut []);
    }
    host.delay(u64::from(descriptor[5]) * 2 + 100);
    for port in 1..=ports {
        let mut status = [0; 4];
        let query = setup(0xA3, 0, 0, port, 4);
        if !host.control(target, query, &mut status) || status[0] & 1 == 0 {
            continue;
        }
        host.control(target, setup(0x23, 3, RESET, port, 0), &mut []);
        for _ in 0..50 {
            host.delay(10);
            if !host.control(target, query, &mut status) || status[2] & 0x10 != 0 {
                break;
            }
        }
        host.control(target, setup(0x23, 1, RESET_DONE, port, 0), &mut []);
        // Habilitado; si no, ahí no hay nada que usar.
        if status[0] & 2 == 0 {
            continue;
        }
        host.delay(10);
        let speed = if status[1] & 2 != 0 {
            Speed::Low
        } else if status[1] & 4 != 0 {
            Speed::High
        } else {
            Speed::Full
        };
        let translator = match (target.speed, speed) {
            (_, Speed::High) => None,
            (Speed::High, _) => Some((target.address, port as u8)),
            _ => target.translator,
        };
        // Uno que falle no impide usar los demás.
        let _ = attach(host, speed, translator, next, depth + 1, found);
    }
    Some(())
}
