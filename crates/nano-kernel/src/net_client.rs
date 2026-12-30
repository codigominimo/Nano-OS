//! Cliente TCP activo mínimo y `GET` de HTTP/1.0, para que el instalador pida
//! el catálogo y los paquetes. El cifrado lo pone `https` por encima.
//!
//! Una petición cada vez, sin reordenar: lo que llega fuera de orden se descarta
//! y el servidor lo repite.

use crate::net::{FRAME_MAX, Nic, be16, be32, checksum, pseudo_header};
use crate::netcfg::{self, Config};
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

const ETHERNET: usize = 14;
const MSS: usize = 1460;
/// Cabe en los búferes de recepción de la tarjeta.
const WINDOW: u16 = 4 * MSS as u16;
const RETRY_MS: u64 = 500;
/// Sin noticias del servidor durante este tiempo, se abandona.
const IDLE_MS: u64 = 10_000;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

/// El error de la biblioteca TLS. No cuenta al comparar.
#[derive(Debug)]
pub struct Cause(pub embedded_tls::TlsError);

impl PartialEq for Cause {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Cause {}

#[derive(Debug, PartialEq, Eq)]
pub enum FetchError {
    /// Nadie contesta.
    Timeout,
    Refused,
    /// La respuesta no cabe en el búfer.
    TooLarge,
    /// No es una respuesta HTTP completa.
    Response,
    Status(u16),
    /// El saludo TLS falló o el servidor no tiene la clave fijada.
    Tls(Cause),
    /// No hay ninguna fuente de aleatoriedad.
    NoEntropy,
}

pub struct Endpoint {
    pub network: Config,
    pub server: [u8; 4],
    pub port: u16,
}

struct Session<'a> {
    nic: &'a mut dyn Nic,
    to: &'a Endpoint,
    peer_mac: [u8; 6],
    local_port: u16,
}

impl Session<'_> {
    fn send(&mut self, sequence: u32, acknowledged: u32, flags: u8, data: &[u8]) {
        self.send_window(sequence, acknowledged, flags, data, WINDOW);
    }

    fn send_window(
        &mut self,
        sequence: u32,
        acknowledged: u32,
        flags: u8,
        data: &[u8],
        window: u16,
    ) {
        let options: &[u8] = if flags & SYN != 0 {
            &[2, 4, (MSS >> 8) as u8, MSS as u8]
        } else {
            &[]
        };
        let mut tcp = Vec::with_capacity(24 + data.len());
        tcp.extend(self.local_port.to_be_bytes());
        tcp.extend(self.to.port.to_be_bytes());
        tcp.extend(sequence.to_be_bytes());
        tcp.extend(acknowledged.to_be_bytes());
        tcp.extend([(((20 + options.len()) / 4) as u8) << 4, flags]);
        tcp.extend(window.to_be_bytes());
        tcp.extend([0; 4]);
        tcp.extend(options);
        tcp.extend(data);
        let sum = checksum(&[
            &pseudo_header(self.to.network.ip, self.to.server, tcp.len()),
            &tcp,
        ]);
        tcp[16..18].copy_from_slice(&sum.to_be_bytes());

        let mut ip = [0; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&((20 + tcp.len()) as u16).to_be_bytes());
        ip[8] = 64;
        ip[9] = 6;
        ip[12..16].copy_from_slice(&self.to.network.ip);
        ip[16..20].copy_from_slice(&self.to.server);
        let sum = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&sum.to_be_bytes());

        let mut frame = Vec::with_capacity(ETHERNET + 20 + tcp.len());
        frame.extend(self.peer_mac);
        frame.extend(self.nic.mac());
        frame.extend([0x08, 0x00]);
        frame.extend(ip);
        frame.extend(tcp);
        self.nic.send(&frame);
    }

    /// (secuencia, confirmación, banderas, datos) si el segmento es de esta
    /// conexión y sus sumas son correctas.
    fn segment<'f>(&self, frame: &'f [u8]) -> Option<(u32, u32, u8, &'f [u8])> {
        let packet = frame.get(ETHERNET..)?;
        if be16(frame, 12) != 0x0800 || packet.len() < 40 || packet[0] >> 4 != 4 {
            return None;
        }
        let header = usize::from(packet[0] & 0x0F) * 4;
        let total = usize::from(be16(packet, 2));
        let packet = packet
            .get(..total)
            .filter(|_| header >= 20 && total >= header + 20)?;
        if checksum(&[&packet[..header]]) != 0
            || be16(packet, 6) & 0x3FFF != 0
            || packet[9] != 6
            || packet[12..16] != self.to.server
            || packet[16..20] != self.to.network.ip
        {
            return None;
        }
        let tcp = &packet[header..];
        let offset = usize::from(tcp[12] >> 4) * 4;
        let pseudo = pseudo_header(self.to.server, self.to.network.ip, tcp.len());
        if offset < 20
            || offset > tcp.len()
            || be16(tcp, 0) != self.to.port
            || be16(tcp, 2) != self.local_port
            || checksum(&[&pseudo, tcp]) != 0
        {
            return None;
        }
        Some((be32(tcp, 4), be32(tcp, 8), tcp[13], &tcp[offset..]))
    }
}

/// Lo recibido y aún sin leer no pasa de aquí.
const BUFFERED: usize = 32 * 1024;

/// Una conexión abierta. Envía un segmento cada vez y espera su confirmación.
pub struct Stream<'a> {
    session: Session<'a>,
    clock: &'a mut dyn FnMut() -> u64,
    frame: Vec<u8>,
    hop: [u8; 4],
    /// Siguiente byte que se espera del servidor.
    next: u32,
    /// Siguiente byte propio y hasta dónde está confirmado.
    sent: u32,
    acknowledged: u32,
    received: VecDeque<u8>,
    finished: bool,
}

/// Abre una conexión. `clock` da milisegundos crecientes y cada conexión
/// necesita un `local_port` distinto.
pub fn connect<'a>(
    nic: &'a mut dyn Nic,
    to: &'a Endpoint,
    local_port: u16,
    clock: &'a mut dyn FnMut() -> u64,
) -> Result<Stream<'a>, FetchError> {
    let initial = crate::net::initial_sequence(clock());
    let hop = to.network.next_hop(to.server);
    let mut stream = Stream {
        session: Session {
            nic,
            to,
            peer_mac: [0; 6],
            local_port,
        },
        clock,
        frame: vec![0; FRAME_MAX],
        hop,
        next: 0,
        sent: initial.wrapping_add(1),
        acknowledged: initial,
        received: VecDeque::new(),
        finished: false,
    };
    stream.session.peer_mac = netcfg::mac_of(stream.session.nic, to.network.ip, hop, stream.clock)
        .map_err(|_| FetchError::Timeout)?;
    stream.wait(
        |s| s.session.send(initial, 0, SYN, b""),
        |s| s.acknowledged != initial,
    )?;
    Ok(stream)
}

impl Stream<'_> {
    fn window(&self) -> u16 {
        BUFFERED
            .saturating_sub(self.received.len())
            .min(usize::from(WINDOW)) as u16
    }

    /// Repite `send` cada poco y atiende la red hasta que se cumple `done`.
    fn wait(
        &mut self,
        mut send: impl FnMut(&mut Self),
        done: impl Fn(&Self) -> bool,
    ) -> Result<(), FetchError> {
        let mut heard = (self.clock)();
        let mut sent_at = None;
        while !done(self) {
            let now = (self.clock)();
            if now - heard > IDLE_MS {
                return Err(FetchError::Timeout);
            }
            if sent_at.is_none_or(|at| now - at >= RETRY_MS) {
                send(self);
                sent_at = Some(now);
            }
            if self.pump()? {
                heard = now;
            }
        }
        Ok(())
    }

    /// Atiende como mucho una trama. `true` si era de esta conexión.
    fn pump(&mut self) -> Result<bool, FetchError> {
        let Some(size) = self.session.nic.receive(&mut self.frame) else {
            return Ok(false);
        };
        let frame = &self.frame[..size.min(FRAME_MAX)];
        let ip = self.session.to.network.ip;
        netcfg::on_arp(self.session.nic, ip, frame, self.hop);
        let Some((sequence, ack, flags, data)) = self.session.segment(frame) else {
            return Ok(false);
        };
        if flags & RST != 0 {
            return Err(FetchError::Refused);
        }
        if flags & SYN != 0 {
            if flags & ACK != 0 && ack == self.sent {
                self.next = sequence.wrapping_add(1);
                self.acknowledged = ack;
            }
            return Ok(true);
        }
        // Las confirmaciones avanzan sin pasar de lo enviado.
        if flags & ACK != 0
            && ack.wrapping_sub(self.acknowledged) <= self.sent.wrapping_sub(self.acknowledged)
        {
            self.acknowledged = ack;
        }
        let mut answer = !data.is_empty() || flags & FIN != 0;
        if sequence == self.next && self.received.len() + data.len() <= BUFFERED {
            self.received.extend(data);
            self.next = self.next.wrapping_add(data.len() as u32);
            if flags & FIN != 0 && !self.finished {
                self.next = self.next.wrapping_add(1);
                self.finished = true;
                answer = true;
            }
        }
        // Confirma lo recibido; repetida, pide lo que falta.
        if answer {
            let window = self.window();
            self.session
                .send_window(self.sent, self.next, ACK, b"", window);
        }
        Ok(true)
    }

    /// Envía el final propio. No espera: la respuesta ya está leída.
    pub fn close(mut self) {
        self.session.send(self.sent, self.next, ACK | FIN, b"");
    }
}

impl embedded_io::Error for FetchError {
    fn kind(&self) -> embedded_io::ErrorKind {
        embedded_io::ErrorKind::Other
    }
}

impl core::fmt::Display for FetchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl core::error::Error for FetchError {}

impl embedded_io::ErrorType for Stream<'_> {
    type Error = FetchError;
}

impl embedded_io::Read for Stream<'_> {
    /// 0 solo cuando el servidor ha cerrado.
    fn read(&mut self, out: &mut [u8]) -> Result<usize, FetchError> {
        if out.is_empty() {
            return Ok(0);
        }
        self.wait(
            |s| {
                let window = s.window();
                s.session.send_window(s.sent, s.next, ACK, b"", window);
            },
            |s| !s.received.is_empty() || s.finished,
        )?;
        let count = out.len().min(self.received.len());
        for (slot, byte) in out.iter_mut().zip(self.received.drain(..count)) {
            *slot = byte;
        }
        Ok(count)
    }
}

impl embedded_io::Write for Stream<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, FetchError> {
        let data = &data[..data.len().min(MSS)];
        if data.is_empty() {
            return Ok(0);
        }
        let start = self.sent;
        self.sent = start.wrapping_add(data.len() as u32);
        let end = self.sent;
        self.wait(
            |s| {
                let window = s.window();
                s.session
                    .send_window(start, s.next, ACK | PSH, data, window);
            },
            |s| s.acknowledged == end,
        )?;
        Ok(data.len())
    }

    fn flush(&mut self) -> Result<(), FetchError> {
        Ok(())
    }
}

/// Pide `path` por una conexión ya abierta y deja la respuesta en `out`;
/// devuelve dónde está el cuerpo.
pub(crate) fn request<S>(
    stream: &mut S,
    path: &str,
    out: &mut [u8],
) -> Result<Range<usize>, FetchError>
where
    S: embedded_io::Read + embedded_io::Write,
{
    let request: Vec<u8> = [b"GET ", path.as_bytes(), b" HTTP/1.0\r\nHost: nano\r\n\r\n"].concat();
    let broken = |_| FetchError::Response;
    stream.write_all(&request).map_err(broken)?;
    stream.flush().map_err(broken)?;
    let mut length = 0;
    loop {
        if length == out.len() {
            // Lleno: solo vale si no queda nada más.
            return body(out).map_err(|_| FetchError::TooLarge);
        }
        match stream.read(&mut out[length..]) {
            // Sin el final de la conexión, la longitud declarada decide.
            Ok(0) | Err(_) => return body(&out[..length]),
            Ok(count) => length += count,
        }
        if let Ok(found) = body(&out[..length]) {
            return Ok(found);
        }
    }
}

/// Sin cifrar: solo para probar el TCP.
#[cfg(test)]
fn get(
    nic: &mut dyn Nic,
    to: &Endpoint,
    local_port: u16,
    path: &str,
    out: &mut [u8],
    clock: &mut dyn FnMut() -> u64,
) -> Result<Range<usize>, FetchError> {
    let mut stream = connect(nic, to, local_port, clock)?;
    let found = request(&mut stream, path, out);
    stream.close();
    found
}

/// Dónde está el cuerpo de una respuesta `200` completa.
fn body(response: &[u8]) -> Result<Range<usize>, FetchError> {
    let end = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(FetchError::Response)?;
    let head = core::str::from_utf8(&response[..end]).map_err(|_| FetchError::Response)?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .filter(|l| l.starts_with("HTTP/1."))
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or(FetchError::Response)?;
    if status != 200 {
        return Err(FetchError::Status(status));
    }
    let declared = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())?
    });
    let start = end + 4;
    // Sin longitud declarada no se distingue un corte del final.
    if declared != Some(response.len() - start) {
        return Err(FetchError::Response);
    }
    Ok(start..response.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const US: [u8; 4] = [10, 0, 2, 15];
    const SERVER: [u8; 4] = [10, 0, 2, 2];
    const fn network(ip: [u8; 4]) -> Config {
        Config {
            ip,
            mask: [255, 255, 255, 0],
            gateway: None,
            dns: None,
        }
    }
    const TARGET: Endpoint = Endpoint {
        network: network(US),
        server: SERVER,
        port: 8000,
    };

    /// Servidor de mentira: responde en trozos, pierde uno la primera vez.
    struct Server {
        response: Vec<u8>,
        queue: VecDeque<Vec<u8>>,
        lose: Option<usize>,
        silent: bool,
    }

    impl Server {
        fn reply(&mut self, sequence: u32, ack: u32, flags: u8, data: &[u8]) {
            let mut peer = Session {
                nic: &mut Capture(&mut self.queue),
                to: &Endpoint {
                    network: network(SERVER),
                    server: US,
                    port: 50000,
                },
                peer_mac: [1; 6],
                local_port: 8000,
            };
            peer.send(sequence, ack, flags, data);
        }
    }

    struct Capture<'a>(&'a mut VecDeque<Vec<u8>>);
    impl Nic for Capture<'_> {
        fn mac(&self) -> [u8; 6] {
            [2; 6]
        }
        fn receive(&mut self, _: &mut [u8]) -> Option<usize> {
            None
        }
        fn send(&mut self, frame: &[u8]) {
            self.0.push_back(frame.to_vec());
        }
    }

    impl Nic for Server {
        fn mac(&self) -> [u8; 6] {
            [1; 6]
        }
        fn receive(&mut self, frame: &mut [u8]) -> Option<usize> {
            let next = self.queue.pop_front()?;
            frame[..next.len()].copy_from_slice(&next);
            Some(next.len())
        }
        fn send(&mut self, frame: &[u8]) {
            if self.silent {
                return;
            }
            if be16(frame, 12) == 0x0806 {
                let mut reply = vec![1; 6];
                reply.extend([2; 6]);
                reply.extend([8, 6, 0, 1, 8, 0, 6, 4, 0, 2]);
                reply.extend([2; 6]);
                reply.extend(SERVER);
                reply.extend([1; 6]);
                reply.extend(US);
                self.queue.push_back(reply);
                return;
            }
            let tcp = &frame[ETHERNET + 20..];
            let (sequence, ack, flags) = (be32(tcp, 4), be32(tcp, 8), tcp[13]);
            let offset = usize::from(tcp[12] >> 4) * 4;
            if flags & SYN != 0 {
                self.reply(999, sequence + 1, SYN | ACK, b"");
            } else if flags & FIN == 0 {
                let request = sequence + (tcp.len() - offset) as u32;
                let start = ack.wrapping_sub(1000) as usize;
                let mut at = start;
                let response = self.response.clone();
                while at < response.len() && at < start + usize::from(WINDOW) {
                    let end = (at + 100).min(response.len());
                    let last = end == response.len();
                    if self.lose == Some(at) {
                        self.lose = None;
                    } else {
                        let flags = if last { ACK | FIN } else { ACK };
                        self.reply(1000 + at as u32, request, flags, &response[at..end]);
                    }
                    at = end;
                }
            }
        }
    }

    fn fetch(response: &[u8], lose: Option<usize>, room: usize) -> Result<Vec<u8>, FetchError> {
        let mut server = Server {
            response: response.to_vec(),
            queue: VecDeque::new(),
            lose,
            silent: response.is_empty(),
        };
        let mut out = vec![0; room];
        let mut now = 0;
        let mut clock = || {
            now += 1;
            now
        };
        let body = get(&mut server, &TARGET, 50000, "/x", &mut out, &mut clock)?;
        Ok(out[body].to_vec())
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        let head = alloc::format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.as_bytes(), body].concat()
    }

    #[test]
    fn downloads_in_pieces_and_recovers_from_a_loss() {
        let body: Vec<u8> = (0..900).map(|i| i as u8).collect();
        assert_eq!(fetch(&ok(&body), None, 2000), Ok(body.clone()));
        assert_eq!(fetch(&ok(&body), Some(200), 2000), Ok(body));
    }

    #[test]
    fn reports_errors() {
        assert_eq!(fetch(b"", None, 100), Err(FetchError::Timeout));
        assert_eq!(fetch(&ok(&[7; 300]), None, 100), Err(FetchError::TooLarge));
        let missing = b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(fetch(missing, None, 100), Err(FetchError::Status(404)));
        let cut = b"HTTP/1.0 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        assert_eq!(fetch(cut, None, 100), Err(FetchError::Response));
    }
}
