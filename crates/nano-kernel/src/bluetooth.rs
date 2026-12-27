//! Teclados y ratones Bluetooth clásicos: HCI, emparejado, L2CAP y HID en
//! protocolo de arranque. No toca el hardware: recibe eventos y datos y
//! responde con órdenes. El cifrado lo hace el adaptador. La clave de enlace no
//! se guarda, así que se empareja en cada arranque. No hay Bluetooth LE.
//! **Sin probar con ningún adaptador.**

use alloc::vec::Vec;

/// Lo que hay que hacer tras un paquete recibido.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Orden HCI.
    Command(Vec<u8>),
    /// Paquete ACL.
    Data(Vec<u8>),
    /// Hay que teclear este número en el teclado y pulsar Intro.
    Passkey(u32),
    Keyboard([u8; 8]),
    Mouse([u8; 3]),
}

const CONTROL: u16 = 0x11;
const INTERRUPT: u16 = 0x13;
/// Nuestros canales, en el orden de los anteriores.
const LOCAL: [u16; 2] = [0x40, 0x41];

#[derive(Default, Clone, Copy)]
struct Channel {
    remote: u16,
    asked: bool,
}

#[derive(Default)]
pub struct Radio {
    handle: u16,
    connecting: bool,
    channels: [Channel; 2],
    partial: Vec<u8>,
    identifier: u8,
}

fn command(opcode: u16, parameters: &[u8]) -> Action {
    let mut out = opcode.to_le_bytes().to_vec();
    out.push(parameters.len() as u8);
    out.extend(parameters);
    Action::Command(out)
}

/// Órdenes iniciales: reinicio, avisos, emparejado simple y búsqueda.
pub fn start() -> [Action; 5] {
    [
        command(0x0C03, &[]),
        command(0x0C01, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x3F]),
        command(0x0C56, &[1]),
        // Admite que un teclado ya emparejado llame.
        command(0x0C1A, &[2]),
        command(0x0401, &[0x33, 0x8B, 0x9E, 0x08, 0]),
    ]
}

fn word(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

impl Radio {
    /// Un evento HCI completo: código, longitud y parámetros.
    pub fn event(&mut self, packet: &[u8]) -> Vec<Action> {
        let mut out = Vec::new();
        let _ = self.handle_event(packet, &mut out);
        out
    }

    fn handle_event(&mut self, packet: &[u8], out: &mut Vec<Action>) -> Option<()> {
        let (&code, rest) = packet.split_first()?;
        let data = rest.get(1..1 + usize::from(*rest.first()?))?;
        match code {
            // Resultados de la búsqueda, con y sin intensidad de señal.
            0x02 | 0x22 | 0x2F if !self.connecting => {
                let class = if code == 0x02 { 10 } else { 9 };
                let [minor, major] = *data.get(class..)?.first_chunk()?;
                // Periférico que es teclado o ratón.
                if major & 0x1F != 5 || minor & 0xC0 == 0 {
                    return Some(());
                }
                self.connecting = true;
                out.push(command(0x0402, &[]));
                let mut parameters = data.get(1..7)?.to_vec();
                parameters.extend([0x18, 0xCC, *data.get(7)?, 0, 0, 0, 1]);
                out.push(command(0x0405, &parameters));
            }
            // Conexión entrante.
            0x04 => {
                let mut parameters = data.get(..6)?.to_vec();
                parameters.push(0);
                self.connecting = true;
                out.push(command(0x0409, &parameters));
            }
            0x03 => {
                if *data.first()? != 0 {
                    self.connecting = false;
                    return Some(());
                }
                self.handle = word(data, 1)? & 0x0FFF;
                self.channels = Default::default();
                out.push(command(0x0411, &self.handle.to_le_bytes()));
            }
            0x05 => {
                // Desconectado: vuelta a buscar.
                self.connecting = false;
                out.push(command(0x0401, &[0x33, 0x8B, 0x9E, 0x08, 0]));
            }
            0x06 if *data.first()? == 0 => {
                let [low, high] = self.handle.to_le_bytes();
                out.push(command(0x0413, &[low, high, 1]));
            }
            0x08 if *data.first()? == 0 => self.open(0, out),
            // Clave de enlace: no hay ninguna guardada.
            0x17 => out.push(command(0x040C, data.get(..6)?)),
            // Capacidades: pantalla, sin teclado.
            0x31 => {
                let mut parameters = data.get(..6)?.to_vec();
                parameters.extend([0, 0, 5]);
                out.push(command(0x042B, &parameters));
            }
            0x33 => out.push(command(0x042C, data.get(..6)?)),
            0x3B => {
                let passkey = u32::from_le_bytes(*data.get(6..)?.first_chunk()?);
                out.push(Action::Passkey(passkey));
            }
            // Teclados anteriores al emparejado simple.
            0x16 => {
                let mut parameters = data.get(..6)?.to_vec();
                parameters.push(4);
                parameters.extend(b"0000");
                parameters.resize(23, 0);
                out.push(command(0x040D, &parameters));
            }
            _ => {}
        }
        Some(())
    }

    /// Envía `payload` por el canal `cid` del otro lado.
    fn send(&self, cid: u16, payload: &[u8], out: &mut Vec<Action>) {
        // Primer fragmento, sin descarte automático.
        let mut packet = (self.handle | 2 << 12).to_le_bytes().to_vec();
        packet.extend((payload.len() as u16 + 4).to_le_bytes());
        packet.extend((payload.len() as u16).to_le_bytes());
        packet.extend(cid.to_le_bytes());
        packet.extend(payload);
        out.push(Action::Data(packet));
    }

    fn signal(&self, code: u8, identifier: u8, words: &[u16], out: &mut Vec<Action>) {
        let mut payload = alloc::vec![code, identifier];
        payload.extend((words.len() as u16 * 2).to_le_bytes());
        for word in words {
            payload.extend(word.to_le_bytes());
        }
        self.send(1, &payload, out);
    }

    fn open(&mut self, index: usize, out: &mut Vec<Action>) {
        if self.channels[index].asked {
            return;
        }
        self.channels[index].asked = true;
        self.identifier = self.identifier.wrapping_add(1).max(1);
        let psm = [CONTROL, INTERRUPT][index];
        self.signal(2, self.identifier, &[psm, LOCAL[index]], out);
    }

    fn configure(&mut self, index: usize, out: &mut Vec<Action>) {
        self.identifier = self.identifier.wrapping_add(1).max(1);
        let remote = self.channels[index].remote;
        self.signal(4, self.identifier, &[remote, 0], out);
    }

    /// Un paquete ACL, que puede ser un fragmento.
    pub fn data(&mut self, packet: &[u8]) -> Vec<Action> {
        let mut out = Vec::new();
        let (Some(header), Some(length)) = (word(packet, 0), word(packet, 2)) else {
            return out;
        };
        let Some(body) = packet.get(4..4 + usize::from(length)) else {
            return out;
        };
        if header >> 12 & 3 != 1 {
            self.partial.clear();
        }
        if self.partial.len() + body.len() > 1024 {
            return out;
        }
        self.partial.extend(body);
        let whole = word(&self.partial, 0).map(|n| usize::from(n) + 4);
        if whole.is_some_and(|n| self.partial.len() >= n) {
            let frame = core::mem::take(&mut self.partial);
            let _ = self.frame(&frame, &mut out);
        }
        out
    }

    fn frame(&mut self, frame: &[u8], out: &mut Vec<Action>) -> Option<()> {
        let (length, cid) = (usize::from(word(frame, 0)?), word(frame, 2)?);
        let payload = frame.get(4..4 + length)?;
        if cid == LOCAL[1] {
            match *payload {
                [0xA1, 1, ref report @ ..] => {
                    out.push(Action::Keyboard(*report.first_chunk()?));
                }
                [0xA1, 2, ref report @ ..] => out.push(Action::Mouse(*report.first_chunk()?)),
                _ => {}
            }
            return Some(());
        }
        if cid != 1 {
            return Some(());
        }
        let (&code, &identifier) = (payload.first()?, payload.get(1)?);
        let body = payload.get(4..)?;
        match code {
            // El otro pide un canal: al volver a conectarse.
            2 => {
                let (psm, remote) = (word(body, 0)?, word(body, 2)?);
                let index = [CONTROL, INTERRUPT].iter().position(|&p| p == psm)?;
                self.channels[index] = Channel {
                    remote,
                    asked: true,
                };
                self.signal(3, identifier, &[LOCAL[index], remote, 0, 0], out);
                self.configure(index, out);
            }
            // Respuesta a nuestra petición.
            3 => {
                let (remote, local) = (word(body, 0)?, word(body, 2)?);
                let index = LOCAL.iter().position(|&c| c == local)?;
                if word(body, 4)? == 0 {
                    self.channels[index].remote = remote;
                    self.configure(index, out);
                }
            }
            // Su configuración se acepta tal cual.
            4 => {
                let index = LOCAL.iter().position(|&c| Some(c) == word(body, 0))?;
                let remote = self.channels[index].remote;
                self.signal(5, identifier, &[remote, 0, 0], out);
            }
            // Aceptaron la nuestra: el siguiente canal o el protocolo.
            5 => match word(body, 0)? {
                0x40 => self.open(1, out),
                0x41 => {
                    let control = self.channels[0].remote;
                    // SET_PROTOCOL: arranque.
                    self.send(control, &[0x70], out);
                }
                _ => {}
            },
            // Información: no se admite ninguna.
            0x0A => self.signal(0x0B, identifier, &[word(body, 0)?, 1], out),
            _ => {}
        }
        Some(())
    }
}
