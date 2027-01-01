//! Red mínima: ARP, IPv4 y un TCP solo pasivo que atiende hasta [`CONNECTIONS`]
//! conexiones a la vez en el puerto 80. En cada una recibe una petición, envía una
//! respuesta y cierra. Las peticiones se entregan de una en una. No sabe nada de
//! HTTP.
//!
//! Una respuesta puede ir por partes ([`Stack::reply_open`] y [`Stack::feed`]):
//! solo se guarda lo enviado sin confirmar, así que no tiene tope de tamaño.
//!
//! No hay control de congestión ni se respeta la ventana del otro extremo: las
//! respuestas son de [`RESPONSE_MAX`] bytes como mucho.

use crate::audit::{self, Kind};
use crate::netcfg::{Config, mac_of, udp};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const PORT: u16 = 80;
pub const REQUEST_MAX: usize = nano_abi::REQUEST_BYTES;
pub const RESPONSE_MAX: usize = nano_abi::RESPONSE_BYTES;
/// Trama Ethernet más larga, sin CRC.
pub const FRAME_MAX: usize = 1514;
/// Segmento que todo equipo admite (RFC 1122).
const MSS: usize = 536;
/// Lo que se guarda de una respuesta por partes: lo más que va en vuelo.
pub const WINDOW: usize = 8 * 1024;
/// En ticks de 10 ms.
const RETRANSMIT: u32 = 50;
const EXPIRE: u32 = 500;

const ETHERNET: usize = 14;
const ARP: u16 = 0x0806;
const IPV4: u16 = 0x0800;
const TCP: u8 = 6;
const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

/// Tarjeta de red.
pub trait Nic {
    fn mac(&self) -> [u8; 6];
    /// Copia la siguiente trama recibida y devuelve su longitud.
    fn receive(&mut self, frame: &mut [u8]) -> Option<usize>;
    fn send(&mut self, frame: &[u8]);
}

struct Connection {
    request: Vec<u8>,
    response: Vec<u8>,
    /// El turno de su petición; 0 mientras no está completa.
    turn: u32,
    mac: [u8; 6],
    ip: [u8; 4],
    port: u16,
    /// Siguiente byte esperado del otro extremo.
    receive_next: u32,
    initial: u32,
    /// Primer byte propio sin confirmar.
    unacked: u32,
    send_next: u32,
    ready: bool,
    replied: bool,
    peer_closed: bool,
    /// Ventana que anuncia el otro extremo.
    window: u16,
    /// Bytes de `response` enviados; `response` empieza en `unacked`.
    sent: usize,
    /// `response` acaba la respuesta, y si ya salió el FIN.
    complete: bool,
    fin: bool,
    age: u32,
    /// El tic en que empezó.
    born: u64,
}

impl Connection {
    fn established(&self) -> bool {
        self.unacked != self.initial
    }

    fn delivered(&self) -> bool {
        self.fin && self.unacked == self.send_next
    }

    /// Puede dejar su sitio a otra: ya entregó o lleva demasiado.
    fn yields(&self, now: u64) -> bool {
        let held = match (self.replied, self.ready) {
            // Respondida: cede si el cliente dejó de recibir.
            (true, _) => u64::from(self.age) >= SLOW,
            (false, true) => now.saturating_sub(self.born) >= HELD,
            (false, false) => now.saturating_sub(self.born) >= SLOW,
        };
        self.delivered() || held
    }
}

struct Segment<'a> {
    mac: [u8; 6],
    ip: [u8; 4],
    port: u16,
    sequence: u32,
    acknowledged: u32,
    flags: u8,
    window: u16,
    data: &'a [u8],
}

pub(crate) fn be16(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

pub(crate) fn be32(data: &[u8], at: usize) -> u32 {
    (u32::from(be16(data, at)) << 16) | u32::from(be16(data, at + 2))
}

/// Suma en complemento a uno de Internet sobre varios trozos (pares salvo el
/// último).
pub(crate) fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum = 0_u32;
    for part in parts {
        for pair in part.chunks(2) {
            sum += u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
        }
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

pub(crate) fn pseudo_header(source: [u8; 4], destination: [u8; 4], length: usize) -> [u8; 12] {
    let mut out = [0; 12];
    out[..4].copy_from_slice(&source);
    out[4..8].copy_from_slice(&destination);
    out[9] = TCP;
    out[10..].copy_from_slice(&(length as u16).to_be_bytes());
    out
}

/// Extrae el segmento TCP dirigido a `ip`, con sumas correctas y sin fragmentar.
fn parse(frame: &[u8], ip: [u8; 4]) -> Option<Segment<'_>> {
    let packet = frame.get(ETHERNET..)?;
    let header = usize::from(*packet.first()? & 0x0F) * 4;
    if packet[0] >> 4 != 4 || header < 20 || packet.len() < header {
        return None;
    }
    let total = usize::from(be16(packet, 2));
    let packet = packet.get(..total).filter(|_| total >= header + 20)?;
    let source: [u8; 4] = *packet[12..].first_chunk()?;
    if checksum(&[&packet[..header]]) != 0
        || be16(packet, 6) & 0x3FFF != 0
        || packet[9] != TCP
        || packet[16..20] != ip
    {
        return None;
    }
    let tcp = &packet[header..];
    let offset = usize::from(tcp[12] >> 4) * 4;
    if offset < 20
        || offset > tcp.len()
        || be16(tcp, 2) != PORT
        || checksum(&[&pseudo_header(source, ip, tcp.len()), tcp]) != 0
    {
        return None;
    }
    Some(Segment {
        mac: *frame[6..].first_chunk()?,
        ip: source,
        port: be16(tcp, 0),
        sequence: be32(tcp, 4),
        acknowledged: be32(tcp, 8),
        flags: tcp[13],
        window: be16(tcp, 14),
        data: &tcp[offset..],
    })
}

/// El origen y el puerto de un intento de conexión a `ip`, sea cual sea.
fn probe(frame: &[u8], ip: [u8; 4]) -> Option<([u8; 4], u16)> {
    let packet = frame.get(ETHERNET..)?;
    let header = usize::from(*packet.first()? & 0x0F) * 4;
    if packet[0] >> 4 != 4 || header < 20 || packet.len() < header + 20 {
        return None;
    }
    if checksum(&[&packet[..header]]) != 0
        || be16(packet, 6) & 0x3FFF != 0
        || packet[9] != TCP
        || packet[16..20] != ip
    {
        return None;
    }
    let tcp = &packet[header..];
    (tcp[13] & (SYN | ACK) == SYN).then_some((*packet[12..].first_chunk()?, be16(tcp, 2)))
}

/// Anota un intento contra un puerto cerrado: puerto arriba, origen abajo.
fn probed(source: [u8; 4], port: u16) {
    let value = u64::from(port) << 32 | u64::from(u32::from_be_bytes(source));
    audit::record_value(Kind::PortBlocked, value);
}

/// Número de secuencia inicial que no se pueda adivinar. Sin fuente física de
/// azar solo varía con el reloj, y sí se puede.
pub(crate) fn initial_sequence(now: u64) -> u32 {
    let random = rand_core::RngCore::next_u32(&mut crate::entropy::Rng);
    random.wrapping_add(now as u32)
}

pub struct Stack {
    mac: [u8; 6],
    ip: [u8; 4],
    open: Vec<Connection>,
    frame: Vec<u8>,
    /// Peticiones completadas, para atenderlas por orden.
    turns: u32,
    /// El turno de la que se entregó y espera respuesta.
    serving: u32,
    /// El último tic visto, para la secuencia sin fuente de azar.
    now: u64,
    /// Si alguien declarado atiende el puerto. Sin él no entra ninguna conexión.
    listening: bool,
    /// Origen, tic en que empezó su cuenta y conexiones pedidas.
    sources: [([u8; 4], u64, u32); SOURCES],
    /// Orígenes que no se atienden y hasta qué tic.
    blocked: [([u8; 4], u64); SOURCES],
}

/// Lo más que dura un bloqueo, en segundos.
const MAX_BLOCK: u64 = 600;
/// Conexiones abiertas a la vez, y cuántas pueden ser del mismo origen.
pub const CONNECTIONS: usize = 8;
const PER_SOURCE: usize = 4;
/// Orígenes que se vigilan a la vez.
const SOURCES: usize = 16;
/// Conexiones que un origen puede pedir en cada ventana (tics de 10 ms).
const BURST: u32 = 32;
const WINDOW_TICKS: u64 = 1000;
/// Lo que se deja a una conexión, sin petición o con ella, si otra espera.
const SLOW: u64 = 100;
const HELD: u64 = 500;

impl Stack {
    /// Cada conexión reserva lo suyo al abrirse; nunca hay más de [`CONNECTIONS`].
    pub fn new(mac: [u8; 6], ip: [u8; 4]) -> Self {
        Self {
            mac,
            ip,
            open: Vec::with_capacity(CONNECTIONS),
            frame: Vec::with_capacity(FRAME_MAX),
            turns: 0,
            serving: 0,
            now: 0,
            listening: false,
            sources: [([0; 4], 0, 0); SOURCES],
            blocked: [([0; 4], 0); SOURCES],
        }
    }

    /// Abre el puerto.
    pub fn listen(&mut self) {
        self.listening = true;
    }

    /// security-ips: no atiende a `ip` durante `ticks`. Sin huecos, sale el que
    /// antes caducaba.
    pub fn block(&mut self, ip: [u8; 4], ticks: u64) {
        let until = self.now.saturating_add(ticks);
        let at = self.blocked.iter().position(|b| b.0 == ip);
        let soonest = || (0..SOURCES).min_by_key(|&i| self.blocked[i].1);
        if let Some(at) = at.or_else(soonest) {
            self.blocked[at] = (ip, until);
        }
        self.open.retain(|c| c.ip != ip);
        audit::record_value(Kind::SourceBlocked, u64::from(u32::from_be_bytes(ip)));
    }

    fn is_blocked(&self, ip: [u8; 4]) -> bool {
        self.blocked.iter().any(|b| b.0 == ip && self.now < b.1)
    }

    /// Cuenta una conexión de `ip`; falso si ya pidió demasiadas.
    fn admit(&mut self, ip: [u8; 4]) -> bool {
        let now = self.now;
        let at = self.sources.iter().position(|s| s.0 == ip);
        let slot = match at {
            Some(at) => &mut self.sources[at],
            None => {
                // Se olvida el más antiguo.
                let Some(oldest) = self.sources.iter_mut().min_by_key(|s| s.1) else {
                    return true;
                };
                *oldest = (ip, now, 0);
                oldest
            }
        };
        if now.saturating_sub(slot.1) >= WINDOW_TICKS {
            (slot.1, slot.2) = (now, 0);
        }
        slot.2 = slot.2.saturating_add(1);
        slot.2 <= BURST
    }

    /// La petición completa que antes llegó y no tiene respuesta.
    fn pending(&self) -> Option<usize> {
        (0..self.open.len())
            .filter(|&i| self.open[i].ready && !self.open[i].replied)
            .min_by_key(|&i| self.open[i].turn)
    }

    /// Si hay una petición que atender.
    pub fn request(&self) -> Option<&[u8]> {
        Some(&self.open[self.pending()?].request)
    }

    /// Entrega la petición pendiente: la respuesta siguiente será para ella.
    pub fn take(&mut self) -> Option<&[u8]> {
        let i = self.pending()?;
        self.serving = self.open[i].turn;
        Some(&self.open[i].request)
    }
    /// Procesa una trama; `out` recibe las que haya que enviar.
    pub fn receive(&mut self, frame: &[u8], out: &mut dyn FnMut(&[u8])) {
        if frame.len() < ETHERNET {
            return;
        }
        match be16(frame, 12) {
            ARP => self.arp(frame, out),
            IPV4 => {
                if let Some(segment) = parse(frame, self.ip) {
                    if !self.is_blocked(segment.ip) {
                        self.tcp(segment, out);
                    }
                } else if let Some((source, port)) = probe(frame, self.ip)
                    && !self.is_blocked(source)
                {
                    probed(source, port);
                }
            }
            _ => {}
        }
    }

    fn arp(&mut self, frame: &[u8], out: &mut dyn FnMut(&[u8])) {
        let Some(arp) = frame.get(ETHERNET..ETHERNET + 28) else {
            return;
        };
        // Ethernet e IPv4, pregunta por nuestra dirección.
        if arp[..8] != [0, 1, 8, 0, 6, 4, 0, 1] || arp[24..28] != self.ip {
            return;
        }
        let mut reply = [0; ETHERNET + 28];
        reply[..6].copy_from_slice(&arp[8..14]);
        reply[6..12].copy_from_slice(&self.mac);
        reply[12..14].copy_from_slice(&ARP.to_be_bytes());
        let body = &mut reply[ETHERNET..];
        body[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
        body[8..14].copy_from_slice(&self.mac);
        body[14..18].copy_from_slice(&self.ip);
        body[18..28].copy_from_slice(&arp[8..18]);
        out(&reply);
    }

    fn tcp(&mut self, s: Segment, out: &mut dyn FnMut(&[u8])) {
        let same = |c: &Connection| c.ip == s.ip && c.port == s.port;
        if s.flags & (SYN | ACK) == SYN {
            let source = u64::from(u32::from_be_bytes(s.ip));
            if !self.listening {
                probed(s.ip, PORT);
                return;
            }
            if !self.admit(s.ip) {
                audit::record_value(Kind::RateLimited, source);
                return;
            }
            // Un SYN repetido rehace la suya.
            self.open.retain(|c| !(c.ip == s.ip && c.port == s.port));
            let of_source = self.open.iter().filter(|c| c.ip == s.ip).count();
            if of_source >= PER_SOURCE || self.open.len() == CONNECTIONS {
                // Se corta la que más tiempo lleva de las que pueden ceder; si no
                // hay, el cliente reintentará.
                let full = of_source >= PER_SOURCE;
                let victim = (0..self.open.len())
                    .filter(|&i| !full || self.open[i].ip == s.ip)
                    .filter(|&i| self.open[i].yields(self.now))
                    .min_by_key(|&i| self.open[i].born);
                let Some(victim) = victim else {
                    return;
                };
                let old = self.open.swap_remove(victim);
                if !old.delivered() {
                    let ip = u64::from(u32::from_be_bytes(old.ip));
                    audit::record_value(Kind::SlowDropped, ip);
                }
            }
            let initial = initial_sequence(self.now);
            self.open.push(Connection {
                request: Vec::with_capacity(REQUEST_MAX),
                response: Vec::new(),
                turn: 0,
                mac: s.mac,
                ip: s.ip,
                port: s.port,
                receive_next: s.sequence.wrapping_add(1),
                initial,
                unacked: initial,
                send_next: initial.wrapping_add(1),
                ready: false,
                replied: false,
                peer_closed: false,
                window: s.window,
                sent: 0,
                complete: false,
                fin: false,
                age: 0,
                born: self.now,
            });
            self.send(self.open.len() - 1, initial, SYN | ACK, 0..0, out);
            return;
        }
        let Some(i) = self.open.iter().position(same) else {
            return;
        };
        if s.flags & RST != 0 {
            self.open.swap_remove(i);
            return;
        }
        let c = &mut self.open[i];
        let advance = s.acknowledged.wrapping_sub(c.unacked);
        let mut moved = false;
        if s.flags & ACK != 0 {
            c.window = s.window;
            if advance != 0 && advance <= c.send_next.wrapping_sub(c.unacked) {
                if c.established() {
                    let taken = (advance as usize).min(c.sent);
                    c.response.drain(..taken);
                    c.sent -= taken;
                }
                c.unacked = s.acknowledged;
                c.age = 0;
                moved = true;
            }
        }
        if !c.established() {
            return;
        }

        let mut answer = !s.data.is_empty();
        if s.sequence == c.receive_next && !s.data.is_empty() && !c.ready {
            let take = s.data.len().min(REQUEST_MAX - c.request.len());
            c.request.extend_from_slice(&s.data[..take]);
            c.receive_next = c.receive_next.wrapping_add(take as u32);
            c.ready = s.flags & PSH != 0 || c.request.len() == REQUEST_MAX;
            if c.ready {
                self.turns = self.turns.wrapping_add(1).max(1);
                c.turn = self.turns;
            }
            c.age = 0;
        }
        if s.flags & FIN != 0 {
            let end = s.sequence.wrapping_add(s.data.len() as u32);
            if end == c.receive_next && !c.peer_closed {
                c.receive_next = c.receive_next.wrapping_add(1);
                c.peer_closed = true;
            }
            answer = true;
        }
        let (sequence, done) = (c.send_next, c.delivered() && c.peer_closed);
        if answer {
            self.send(i, sequence, ACK, 0..0, out);
        }
        if moved {
            self.pump(i, out);
        }
        if done {
            self.open.swap_remove(i);
        }
    }
    /// Envía un segmento con `data` (un rango de la respuesta).
    fn send(
        &mut self,
        index: usize,
        sequence: u32,
        flags: u8,
        data: core::ops::Range<usize>,
        out: &mut dyn FnMut(&[u8]),
    ) {
        let Some(c) = self.open.get(index) else {
            return;
        };
        // Solo el SYN lleva opciones: el tamaño de segmento.
        let options: &[u8] = if flags & SYN != 0 {
            &[2, 4, 0x02, 0x18]
        } else {
            &[]
        };
        let tcp_length = 20 + options.len() + data.len();
        let mut header = [0; 40];
        header[0] = 0x45;
        header[2..4].copy_from_slice(&((20 + tcp_length) as u16).to_be_bytes());
        header[8] = 64;
        header[9] = TCP;
        header[12..16].copy_from_slice(&self.ip);
        header[16..20].copy_from_slice(&c.ip);
        let sum = checksum(&[&header[..20]]);
        header[10..12].copy_from_slice(&sum.to_be_bytes());
        header[20..22].copy_from_slice(&PORT.to_be_bytes());
        header[22..24].copy_from_slice(&c.port.to_be_bytes());
        header[24..28].copy_from_slice(&sequence.to_be_bytes());
        header[28..32].copy_from_slice(&c.receive_next.to_be_bytes());
        header[32] = (((20 + options.len()) / 4) as u8) << 4;
        header[33] = flags;
        header[34..36].copy_from_slice(&(REQUEST_MAX as u16).to_be_bytes());

        self.frame.clear();
        self.frame.extend_from_slice(&c.mac);
        self.frame.extend_from_slice(&self.mac);
        self.frame.extend_from_slice(&IPV4.to_be_bytes());
        self.frame.extend_from_slice(&header);
        self.frame.extend_from_slice(options);
        self.frame.extend_from_slice(&c.response[data]);
        let tcp = &self.frame[ETHERNET + 20..];
        let sum = checksum(&[&pseudo_header(self.ip, c.ip, tcp.len()), tcp]);
        self.frame[ETHERNET + 36..ETHERNET + 38].copy_from_slice(&sum.to_be_bytes());
        out(&self.frame);
    }

    /// Envía los bytes `from..to` de lo guardado, con el FIN si `fin`.
    fn segments(
        &mut self,
        i: usize,
        from: usize,
        to: usize,
        fin: bool,
        out: &mut dyn FnMut(&[u8]),
    ) {
        let start = self.open[i].unacked;
        let mut at = from;
        loop {
            let end = (at + MSS).min(to);
            let flags = match (end == to, fin) {
                (true, true) => ACK | PSH | FIN,
                (true, false) => ACK | PSH,
                _ => ACK,
            };
            self.send(i, start.wrapping_add(at as u32), flags, at..end, out);
            if end == to {
                return;
            }
            at = end;
        }
    }

    /// Envía lo nuevo que quepa en la ventana del otro extremo.
    fn pump(&mut self, i: usize, out: &mut dyn FnMut(&[u8])) {
        let c = &mut self.open[i];
        if !c.replied || c.fin {
            return;
        }
        let (from, length) = (c.sent, c.response.len());
        let to = length.min(usize::from(c.window)).max(from);
        let fin = c.complete && to == length;
        if to == from && !fin {
            return;
        }
        c.sent = to;
        c.fin = fin;
        c.send_next = c.unacked.wrapping_add(to as u32 + u32::from(fin));
        self.segments(i, from, to, fin, out);
    }
    /// La conexión entregada con [`Self::take`] que aún espera respuesta.
    fn taken(&self) -> Option<usize> {
        let serving = |c: &Connection| c.ready && !c.replied && c.turn == self.serving;
        self.open.iter().position(serving)
    }

    fn respond(&mut self, data: &[u8], complete: bool, out: &mut dyn FnMut(&[u8])) -> Option<u32> {
        let i = self.taken().filter(|_| data.len() <= RESPONSE_MAX)?;
        let c = &mut self.open[i];
        c.response.extend_from_slice(data);
        (c.replied, c.complete, c.age) = (true, complete, 0);
        let id = c.turn;
        self.pump(i, out);
        Some(id)
    }

    /// Responde a la petición entregada con [`Self::take`] y cierra. `false` si
    /// ya no está.
    pub fn reply(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8])) -> bool {
        self.respond(data, true, out).is_some()
    }

    /// Como [`Self::reply`], pero `head` es solo el principio: el resto llega
    /// con [`Self::feed`], con el identificador que se devuelve.
    pub fn reply_open(&mut self, head: &[u8], out: &mut dyn FnMut(&[u8])) -> Option<u32> {
        self.respond(head, false, out)
    }

    fn streaming(&self, id: u32) -> Option<usize> {
        let open = |c: &Connection| c.replied && !c.complete && c.turn == id;
        self.open.iter().position(open)
    }

    /// Cuántos bytes más admite la respuesta `id`; `None` si ya no está.
    pub fn room(&self, id: u32) -> Option<usize> {
        let held = self.open[self.streaming(id)?].response.len();
        Some(WINDOW.saturating_sub(held))
    }

    /// Añade a la respuesta `id` un trozo de [`Self::room`] bytes como mucho.
    pub fn feed(&mut self, id: u32, data: &[u8], last: bool, out: &mut dyn FnMut(&[u8])) {
        let Some(i) = self.streaming(id) else {
            return;
        };
        let c = &mut self.open[i];
        c.response.extend_from_slice(data);
        c.complete = last;
        self.pump(i, out);
    }
    /// Cada 10 ms: retransmite y abandona conexiones paradas.
    pub fn tick(&mut self, out: &mut dyn FnMut(&[u8])) {
        for c in &mut self.open {
            c.age += 1;
        }
        self.open.retain(|c| c.age <= EXPIRE);
        for i in 0..self.open.len() {
            let c = &self.open[i];
            if !c.age.is_multiple_of(RETRANSMIT) {
                continue;
            }
            if !c.established() {
                let initial = c.initial;
                self.send(i, initial, SYN | ACK, 0..0, out);
            } else if c.replied && !c.delivered() {
                let (mut sent, fin) = (c.sent, c.fin);
                // Ventana cerrada: un byte pregunta si ya se abrió.
                if sent == 0 && !fin && !c.response.is_empty() {
                    sent = 1;
                    let c = &mut self.open[i];
                    (c.sent, c.send_next) = (1, c.unacked.wrapping_add(1));
                }
                if sent > 0 || fin {
                    self.segments(i, 0, sent, fin, out);
                }
            }
        }
    }
}
/// Una tarjeta con su pila.
pub struct Service {
    nic: Box<dyn Nic>,
    stack: Stack,
    buffer: Vec<u8>,
    ticked: u64,
    config: Config,
    /// Milisegundos crecientes.
    clock: Box<dyn FnMut() -> u64>,
    ports: u16,
    /// La MAC del siguiente salto hacia el último destino, o hasta cuándo no
    /// volver a preguntarla.
    hop: ([u8; 4], Result<[u8; 6], u64>),
}

impl Service {
    pub fn new(nic: Box<dyn Nic>, config: Config, clock: Box<dyn FnMut() -> u64>) -> Self {
        let stack = Stack::new(nic.mac(), config.ip);
        Self {
            nic,
            stack,
            buffer: vec![0; FRAME_MAX],
            ticked: 0,
            config,
            clock,
            ports: 0,
            hop: ([0; 4], Err(0)),
        }
    }

    /// Atiende lo recibido; `now` es el contador de ticks.
    pub fn poll(&mut self, now: u64) {
        self.stack.now = now;
        let nic = &mut self.nic;
        // Como mucho 32 tramas: una inundación no retiene el kernel.
        for _ in 0..32 {
            let Some(length) = nic.receive(&mut self.buffer) else {
                break;
            };
            let frame = &self.buffer[..length.min(FRAME_MAX)];
            self.stack.receive(frame, &mut |out| nic.send(out));
        }
        if now != self.ticked {
            self.ticked = now;
            self.stack.tick(&mut |out| nic.send(out));
        }
    }

    pub fn config(&self) -> Config {
        self.config
    }

    /// La tarjeta y el reloj, para pedir algo a otra máquina.
    pub(crate) fn parts(&mut self) -> (&mut dyn Nic, &mut dyn FnMut() -> u64) {
        (self.nic.as_mut(), self.clock.as_mut())
    }

    /// Un puerto de origen distinto para cada conexión.
    pub(crate) fn local_port(&mut self) -> u16 {
        self.ports = self.ports.wrapping_add(1);
        49152 + (((self.clock)() as u16).wrapping_add(self.ports) % 16000)
    }

    /// Envía cada línea en un datagrama de syslog, sin confirmación: pueden
    /// perderse. alse si no se llega al destino.
    pub fn syslog(&mut self, to: ([u8; 4], u16), lines: &[String]) -> bool {
        let (ip, port) = to;
        let now = (self.clock)();
        let mac = match self.hop {
            (known, Ok(mac)) if known == ip => mac,
            (known, Err(until)) if known == ip && now < until => return false,
            _ => {
                let hop = self.config.next_hop(ip);
                let found = mac_of(self.nic.as_mut(), self.config.ip, hop, self.clock.as_mut());
                // Sin respuesta no se insiste en un minuto: la espera para todo.
                self.hop = (ip, found.map_err(|_| (self.clock)() + 60_000));
                let Ok(mac) = self.hop.1 else {
                    return false;
                };
                mac
            }
        };
        let macs = (self.nic.mac(), mac);
        let source = self.local_port();
        for line in lines.iter().flat_map(|batch| batch.lines()) {
            // Prioridad 134: aviso informativo de uso local.
            let mut data = format!("<134>nano: {line}").into_bytes();
            data.truncate(1024);
            let frame = udp(macs, (self.config.ip, ip), (source, port), &data);
            self.nic.send(&frame);
        }
        true
    }

    /// Abre el puerto: lo pide quien tiene declarada la red.
    pub fn listen(&mut self) {
        self.stack.listen();
    }

    pub fn request(&self) -> Option<&[u8]> {
        self.stack.request()
    }

    /// Bloquea `ip` un tiempo, salvo que sea la puerta de enlace o este equipo:
    /// nadie se queda fuera de su propia red.
    pub fn block(&mut self, ip: [u8; 4], seconds: u64) -> bool {
        let spared = ip == self.config.ip || Some(ip) == self.config.gateway || ip == [0; 4];
        if !spared {
            self.stack.block(ip, seconds.min(MAX_BLOCK) * 100);
        }
        !spared
    }

    pub fn take(&mut self) -> Option<&[u8]> {
        self.stack.take()
    }

    pub fn reply_open(&mut self, head: &[u8]) -> Option<u32> {
        let nic = &mut self.nic;
        self.stack.reply_open(head, &mut |out| nic.send(out))
    }

    pub fn room(&self, id: u32) -> Option<usize> {
        self.stack.room(id)
    }

    pub fn feed(&mut self, id: u32, data: &[u8], last: bool) {
        let nic = &mut self.nic;
        self.stack.feed(id, data, last, &mut |out| nic.send(out));
    }

    pub fn reply(&mut self, data: &[u8]) -> bool {
        let nic = &mut self.nic;
        self.stack.reply(data, &mut |out| nic.send(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    const US: [u8; 4] = [10, 0, 2, 15];
    const PEER: [u8; 4] = [10, 0, 2, 2];

    /// Trama TCP del cliente.
    fn client(port: u16, sequence: u32, acknowledged: u32, flags: u8, data: &[u8]) -> Vec<u8> {
        let mut tcp = vec![0; 20];
        tcp[..2].copy_from_slice(&port.to_be_bytes());
        tcp[2..4].copy_from_slice(&PORT.to_be_bytes());
        tcp[4..8].copy_from_slice(&sequence.to_be_bytes());
        tcp[8..12].copy_from_slice(&acknowledged.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = flags;
        tcp[14..16].copy_from_slice(&u16::MAX.to_be_bytes());
        tcp.extend_from_slice(data);
        let sum = checksum(&[&pseudo_header(PEER, US, tcp.len()), &tcp]);
        tcp[16..18].copy_from_slice(&sum.to_be_bytes());
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, TCP, 0, 0];
        ip.extend(PEER);
        ip.extend(US);
        ip[2..4].copy_from_slice(&((20 + tcp.len()) as u16).to_be_bytes());
        let sum = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&sum.to_be_bytes());
        let mut frame = [[2; 6], [3; 6]].concat();
        frame.extend(IPV4.to_be_bytes());
        frame.extend(ip);
        frame.extend(tcp);
        frame
    }

    /// (secuencia, confirmación, banderas, datos) de lo que sale.
    type Sent = Vec<(u32, u32, u8, Vec<u8>)>;

    fn collect(run: impl FnOnce(&mut dyn FnMut(&[u8]))) -> Sent {
        let mut sent = Vec::new();
        run(&mut |f: &[u8]| {
            let ip = &f[ETHERNET..];
            assert_eq!(checksum(&[&ip[..20]]), 0);
            let tcp = &ip[20..usize::from(be16(ip, 2))];
            assert_eq!(checksum(&[&pseudo_header(US, PEER, tcp.len()), tcp]), 0);
            let data = tcp[usize::from(tcp[12] >> 4) * 4..].to_vec();
            sent.push((be32(tcp, 4), be32(tcp, 8), tcp[13], data));
        });
        sent
    }

    fn give(stack: &mut Stack, frame: &[u8]) -> Sent {
        collect(|out| stack.receive(frame, out))
    }

    /// Conecta y envía la petición; devuelve el número de secuencia del servidor.
    fn request(stack: &mut Stack, port: u16) -> u32 {
        let syn = give(stack, &client(port, 100, 0, SYN, b""));
        assert_eq!((syn[0].1, syn[0].2), (101, SYN | ACK));
        let server = syn[0].0.wrapping_add(1);
        assert!(give(stack, &client(port, 101, server, ACK, b"")).is_empty());
        let ack = give(stack, &client(port, 101, server, ACK | PSH, b"hola"));
        assert_eq!((ack[0].1, ack[0].2), (105, ACK));
        assert_eq!(stack.take(), Some(&b"hola"[..]));
        server
    }

    fn open_stack() -> Stack {
        let mut stack = Stack::new([9; 6], US);
        stack.listen();
        stack
    }

    #[test]
    fn a_blocked_source_is_ignored_until_it_expires() {
        let mut stack = open_stack();
        stack.block(PEER, 100);
        assert!(give(&mut stack, &client(1, 100, 0, SYN, b"")).is_empty());
        stack.now = 100;
        assert_eq!(give(&mut stack, &client(1, 100, 0, SYN, b"")).len(), 1);
    }

    #[test]
    fn a_connection_attempt_on_any_port_is_seen() {
        let mut frame = client(1, 100, 0, SYN, b"");
        assert_eq!(probe(&frame, US), Some((PEER, PORT)));
        frame[ETHERNET + 23] = 22;
        assert_eq!(probe(&frame, US), Some((PEER, 22)));
        assert!(probe(&client(1, 100, 0, ACK, b""), US).is_none());
    }

    #[test]
    fn an_undeclared_port_does_not_answer() {
        let mut stack = Stack::new([9; 6], US);
        assert!(give(&mut stack, &client(1, 100, 0, SYN, b"")).is_empty());
    }

    #[test]
    fn a_source_cannot_hold_every_connection() {
        let mut stack = open_stack();
        for port in 1..=PER_SOURCE as u16 {
            assert_eq!(give(&mut stack, &client(port, 100, 0, SYN, b"")).len(), 1);
        }
        assert!(give(&mut stack, &client(9, 100, 0, SYN, b"")).is_empty());
        // Las lentas ceden su sitio.
        stack.now = SLOW;
        request(&mut stack, 9);
        assert_eq!(stack.open.len(), PER_SOURCE);
    }

    #[test]
    fn an_idle_connection_does_not_delay_another() {
        let mut stack = open_stack();
        give(&mut stack, &client(1, 100, 0, SYN, b""));
        request(&mut stack, 2);
        assert!(stack.reply(b"ok", &mut |_| {}));
    }

    #[test]
    fn each_request_gets_its_own_answer_in_order() {
        let mut stack = open_stack();
        for port in [1_u16, 2] {
            let syn = give(&mut stack, &client(port, 100, 0, SYN, b""));
            let server = syn[0].0.wrapping_add(1);
            let data = port.to_string();
            give(
                &mut stack,
                &client(port, 101, server, ACK | PSH, data.as_bytes()),
            );
        }
        for wanted in ["1", "2"] {
            assert_eq!(stack.take(), Some(wanted.as_bytes()));
            let sent = collect(|out| assert!(stack.reply(wanted.as_bytes(), out)));
            assert_eq!(sent[0].3, wanted.as_bytes());
        }
        assert!(stack.take().is_none());
    }

    #[test]
    fn a_reply_for_a_gone_connection_reaches_nobody() {
        let mut stack = open_stack();
        let server = request(&mut stack, 1);
        let syn = give(&mut stack, &client(2, 100, 0, SYN, b""));
        let other = syn[0].0.wrapping_add(1);
        give(&mut stack, &client(2, 101, other, ACK | PSH, b"x"));
        give(&mut stack, &client(1, 105, server, RST, b""));
        assert!(!stack.reply(b"secreto", &mut |_| panic!("no es para otro")));
    }
    #[test]
    fn a_source_cannot_ask_without_limit() {
        let mut stack = open_stack();
        let syn = client(1, 100, 0, SYN, b"");
        for _ in 0..BURST {
            assert_eq!(give(&mut stack, &syn).len(), 1);
        }
        assert!(give(&mut stack, &syn).is_empty());
        stack.now = WINDOW_TICKS;
        assert_eq!(give(&mut stack, &syn).len(), 1);
    }

    #[test]
    fn answers_arp_for_its_own_address_only() {
        let mut stack = open_stack();
        let mut frame = [[0xFF; 6], [3; 6]].concat();
        frame.extend(ARP.to_be_bytes());
        frame.extend([0, 1, 8, 0, 6, 4, 0, 1]);
        frame.extend([3; 6]);
        frame.extend(PEER);
        frame.extend([0; 6]);
        frame.extend(US);
        let mut replies = Vec::new();
        stack.receive(&frame, &mut |f| replies.push(f.to_vec()));
        assert_eq!(replies[0][..6], [3; 6]);
        assert_eq!(replies[0][22..28], [9; 6]);
        *frame.last_mut().unwrap() = 99;
        stack.receive(&frame, &mut |_| panic!("no es para nosotros"));
    }

    #[test]
    fn serves_a_segmented_response_and_closes() {
        let mut stack = open_stack();
        let server = request(&mut stack, 5000);
        let body: Vec<u8> = (0..1200).map(|i| i as u8).collect();
        let sent = collect(|out| assert!(stack.reply(&body, out)));
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].2, ACK | PSH | FIN);
        let joined: Vec<u8> = sent.iter().flat_map(|s| s.3.clone()).collect();
        assert_eq!(joined, body);
        assert!(stack.request().is_none());

        // Solo llega la confirmación del primer segmento: reenvía el resto.
        give(&mut stack, &client(5000, 105, server + 536, ACK, b""));
        let again = collect(|out| (0..RETRANSMIT).for_each(|_| stack.tick(out)));
        assert_eq!(again.len(), 2);
        assert_eq!(again[0].0, server + 536);

        let end = server + 1201;
        let last = give(&mut stack, &client(5000, 105, end, ACK | FIN, b""));
        assert_eq!((last[0].1, last[0].2), (106, ACK));
        assert!(stack.open.is_empty());
    }

    #[test]
    fn a_long_response_goes_out_as_it_is_acknowledged() {
        let mut stack = open_stack();
        let server = request(&mut stack, 1);
        let body: Vec<u8> = (0..100_000_u32).map(|i| (i % 251) as u8).collect();
        let mut id = 0;
        let mut sent = collect(|out| id = stack.reply_open(b"", out).unwrap());
        let (mut given, mut got) = (0, Vec::new());
        loop {
            while let Some(room) = stack.room(id).filter(|&r| r > 0) {
                let end = (given + room).min(body.len());
                let last = end == body.len();
                sent.extend(collect(|out| stack.feed(id, &body[given..end], last, out)));
                given = end;
            }
            let mut fin = false;
            for segment in sent.drain(..) {
                let at = segment.0.wrapping_sub(server) as usize;
                if at == got.len() {
                    got.extend(segment.3);
                    fin |= segment.2 & FIN != 0;
                }
            }
            let end = server + got.len() as u32 + u32::from(fin);
            sent = give(&mut stack, &client(1, 105, end, ACK, b""));
            if fin {
                break;
            }
        }
        assert_eq!(got, body);
        assert!(stack.room(id).is_none());
    }

    #[test]
    fn a_closed_window_is_probed_and_not_overrun() {
        let mut stack = open_stack();
        let server = request(&mut stack, 1);
        let mut closed = client(1, 105, server, ACK, b"");
        let tcp = ETHERNET + 20;
        closed[tcp + 14..tcp + 16].fill(0);
        closed[tcp + 16..tcp + 18].fill(0);
        let sum = checksum(&[&pseudo_header(PEER, US, 20), &closed[tcp..]]);
        closed[tcp + 16..tcp + 18].copy_from_slice(&sum.to_be_bytes());
        give(&mut stack, &closed);
        assert!(collect(|out| assert!(stack.reply(b"hola", out))).is_empty());
        let probe = collect(|out| (0..RETRANSMIT).for_each(|_| stack.tick(out)));
        assert_eq!(probe[0].3, b"h");
    }

    #[test]
    fn initial_sequences_do_not_follow_a_pattern() {
        let first: Vec<u32> = (0..3).map(|_| initial_sequence(0)).collect();
        assert_ne!(
            first[1].wrapping_sub(first[0]),
            first[2].wrapping_sub(first[1])
        );
    }

    #[test]
    fn idle_connections_expire() {
        let mut stack = open_stack();
        give(&mut stack, &client(1, 100, 0, SYN, b""));
        collect(|out| (0..=EXPIRE).for_each(|_| stack.tick(out)));
        assert!(stack.open.is_empty());
    }
    #[test]
    fn ignores_damaged_segments() {
        let mut stack = open_stack();
        let good = client(1, 100, 0, SYN, b"");
        for at in [ETHERNET + 8, ETHERNET + 24, ETHERNET + 19] {
            let mut bad = good.clone();
            bad[at] ^= 1;
            assert!(give(&mut stack, &bad).is_empty(), "byte {at}");
        }
        for length in 0..good.len() {
            assert!(give(&mut stack, &good[..length]).is_empty());
        }
        assert_eq!(give(&mut stack, &good).len(), 1);
    }
}
