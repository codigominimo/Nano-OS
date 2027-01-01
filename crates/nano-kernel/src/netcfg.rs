//! Configuración de red: ARP activo, cliente DHCP y consultas DNS de
//! direcciones IPv4. La concesión DHCP no se renueva y del DNS solo se usa el
//! primer servidor y la primera dirección. Ni DHCP ni DNS van autenticados: lo
//! que se instale se sigue comprobando con su firma.

use crate::net::{FRAME_MAX, Nic, be16, checksum};
use alloc::vec;
use alloc::vec::Vec;

const ETHERNET: usize = 14;
const RETRY_MS: u64 = 1_000;
const TIMEOUT_MS: u64 = 8_000;
const BROADCAST: [u8; 4] = [255; 4];
const COOKIE: [u8; 4] = [99, 130, 83, 99];
/// Cabecera BOOTP, antes de las opciones.
const BOOTP: usize = 236;

const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub ip: [u8; 4],
    pub mask: [u8; 4],
    pub gateway: Option<[u8; 4]>,
    pub dns: Option<[u8; 4]>,
}

impl Config {
    /// A quién entregar la trama para llegar a `destination`.
    pub fn next_hop(&self, destination: [u8; 4]) -> [u8; 4] {
        let local = (0..4).all(|i| destination[i] & self.mask[i] == self.ip[i] & self.mask[i]);
        match self.gateway {
            Some(gateway) if !local => gateway,
            _ => destination,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NetError {
    Timeout,
    /// El servidor DHCP rechazó la petición.
    Refused,
    /// El nombre no es válido o no tiene dirección.
    NoSuchName,
}

/// Envía una pregunta (1) o una respuesta (2) ARP.
pub(crate) fn arp(
    nic: &mut dyn Nic,
    ours: [u8; 4],
    operation: u8,
    target_mac: [u8; 6],
    target: [u8; 4],
) {
    let mut frame = Vec::with_capacity(ETHERNET + 28);
    let destination = if operation == 1 {
        [0xFF; 6]
    } else {
        target_mac
    };
    frame.extend(destination);
    frame.extend(nic.mac());
    frame.extend([0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, operation]);
    frame.extend(nic.mac());
    frame.extend(ours);
    frame.extend(target_mac);
    frame.extend(target);
    nic.send(&frame);
}

/// Responde a las preguntas por nuestra dirección y devuelve la MAC si la trama
/// es la respuesta de `hop`.
pub(crate) fn on_arp(
    nic: &mut dyn Nic,
    ours: [u8; 4],
    frame: &[u8],
    hop: [u8; 4],
) -> Option<[u8; 6]> {
    let body = frame.get(ETHERNET..ETHERNET + 28)?;
    if be16(frame, 12) != 0x0806 || body[24..28] != ours {
        return None;
    }
    let mac: [u8; 6] = *body[8..].first_chunk()?;
    let sender: [u8; 4] = *body[14..].first_chunk()?;
    if body[7] == 1 {
        arp(nic, ours, 2, mac, sender);
    }
    (body[7] == 2 && sender == hop).then_some(mac)
}

/// Envía cada [`RETRY_MS`] lo que haga `send` hasta que `accept` reconozca una
/// trama.
fn exchange<T>(
    nic: &mut dyn Nic,
    clock: &mut dyn FnMut() -> u64,
    mut send: impl FnMut(&mut dyn Nic),
    mut accept: impl FnMut(&mut dyn Nic, &[u8]) -> Option<T>,
) -> Result<T, NetError> {
    let mut frame = vec![0; FRAME_MAX];
    let started = clock();
    let mut sent_at = None;
    loop {
        let now = clock();
        if now - started > TIMEOUT_MS {
            return Err(NetError::Timeout);
        }
        if sent_at.is_none_or(|at| now - at >= RETRY_MS) {
            send(nic);
            sent_at = Some(now);
        }
        if let Some(length) = nic.receive(&mut frame)
            && let Some(found) = accept(nic, &frame[..length.min(FRAME_MAX)])
        {
            return Ok(found);
        }
    }
}

/// La MAC de un vecino de la red local.
pub(crate) fn mac_of(
    nic: &mut dyn Nic,
    ours: [u8; 4],
    hop: [u8; 4],
    clock: &mut dyn FnMut() -> u64,
) -> Result<[u8; 6], NetError> {
    exchange(
        nic,
        clock,
        |nic| arp(nic, ours, 1, [0; 6], hop),
        |nic, frame| on_arp(nic, ours, frame, hop),
    )
}

/// Trama Ethernet + IPv4 + UDP. La suma UDP es opcional en IPv4 y va a cero.
pub(crate) fn udp(
    macs: ([u8; 6], [u8; 6]),
    addresses: ([u8; 4], [u8; 4]),
    ports: (u16, u16),
    data: &[u8],
) -> Vec<u8> {
    let mut ip = [0; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((28 + data.len()) as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 17;
    ip[12..16].copy_from_slice(&addresses.0);
    ip[16..20].copy_from_slice(&addresses.1);
    let sum = checksum(&[&ip]);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());

    let mut frame = Vec::with_capacity(ETHERNET + 28 + data.len());
    frame.extend(macs.1);
    frame.extend(macs.0);
    frame.extend([0x08, 0x00]);
    frame.extend(ip);
    frame.extend(ports.0.to_be_bytes());
    frame.extend(ports.1.to_be_bytes());
    frame.extend(((8 + data.len()) as u16).to_be_bytes());
    frame.extend([0, 0]);
    frame.extend(data);
    frame
}

/// (origen, puerto de origen, puerto de destino, datos) de un datagrama entero.
fn parse_udp(frame: &[u8]) -> Option<([u8; 4], u16, u16, &[u8])> {
    let packet = frame.get(ETHERNET..)?;
    if be16(frame, 12) != 0x0800 || packet.len() < 28 || packet[0] >> 4 != 4 {
        return None;
    }
    let header = usize::from(packet[0] & 0x0F) * 4;
    let total = usize::from(be16(packet, 2));
    let packet = packet
        .get(..total)
        .filter(|_| header >= 20 && total >= header + 8)?;
    if checksum(&[&packet[..header]]) != 0 || be16(packet, 6) & 0x3FFF != 0 || packet[9] != 17 {
        return None;
    }
    let datagram = &packet[header..];
    let data = datagram.get(8..usize::from(be16(datagram, 4)))?;
    Some((
        *packet[12..].first_chunk()?,
        be16(datagram, 0),
        be16(datagram, 2),
        data,
    ))
}

struct Reply {
    kind: u8,
    ip: [u8; 4],
    server: [u8; 4],
    config: Config,
}

fn dhcp_message(mac: [u8; 6], xid: u32, options: &[u8]) -> Vec<u8> {
    let mut message = vec![0; BOOTP];
    message[..4].copy_from_slice(&[1, 1, 6, 0]);
    message[4..8].copy_from_slice(&xid.to_be_bytes());
    // Que responda por difusión: todavía no tenemos dirección.
    message[10] = 0x80;
    message[28..34].copy_from_slice(&mac);
    message.extend(COOKIE);
    message.extend(options);
    message.push(255);
    udp((mac, [0xFF; 6]), ([0; 4], BROADCAST), (68, 67), &message)
}

fn dhcp_reply(frame: &[u8], mac: [u8; 6], xid: u32) -> Option<Reply> {
    let (_, source, destination, data) = parse_udp(frame)?;
    if (source, destination) != (67, 68)
        || data.len() < BOOTP + 4
        || data[0] != 2
        || data[4..8] != xid.to_be_bytes()
        || data[28..34] != mac
        || data[BOOTP..BOOTP + 4] != COOKIE
    {
        return None;
    }
    let ip: [u8; 4] = *data[16..].first_chunk()?;
    let mut reply = Reply {
        kind: 0,
        ip,
        server: [0; 4],
        config: Config {
            ip,
            mask: [255, 255, 255, 0],
            gateway: None,
            dns: None,
        },
    };
    let mut rest = &data[BOOTP + 4..];
    while let [code, tail @ ..] = rest {
        if *code == 255 {
            break;
        }
        if *code == 0 {
            rest = tail;
            continue;
        }
        let (&length, tail) = tail.split_first()?;
        let value = tail.get(..usize::from(length))?;
        rest = &tail[usize::from(length)..];
        let address = value.first_chunk::<4>().copied();
        match code {
            1 => reply.config.mask = address?,
            3 => reply.config.gateway = address,
            6 => reply.config.dns = address,
            53 => reply.kind = *value.first()?,
            54 => reply.server = address?,
            _ => {}
        }
    }
    Some(reply)
}

/// Pide una dirección. `xid` distingue nuestra petición de otras.
pub fn dhcp(
    nic: &mut dyn Nic,
    xid: u32,
    clock: &mut dyn FnMut() -> u64,
) -> Result<Config, NetError> {
    let mac = nic.mac();
    // Máscara, puerta de enlace y DNS.
    const WANTED: [u8; 5] = [55, 3, 1, 3, 6];
    let discover = [&[53, 1, DISCOVER][..], &WANTED].concat();
    let offer = exchange(
        nic,
        clock,
        |nic| nic.send(&dhcp_message(mac, xid, &discover)),
        |_, frame| dhcp_reply(frame, mac, xid).filter(|r| r.kind == OFFER),
    )?;
    let mut request = [&[53, 1, REQUEST][..], &WANTED, &[50, 4]].concat();
    request.extend(offer.ip);
    request.extend([54, 4]);
    request.extend(offer.server);
    let answer = exchange(
        nic,
        clock,
        |nic| nic.send(&dhcp_message(mac, xid, &request)),
        |_, frame| dhcp_reply(frame, mac, xid).filter(|r| r.kind == ACK || r.kind == NAK),
    )?;
    match answer.kind {
        ACK => Ok(answer.config),
        _ => Err(NetError::Refused),
    }
}

fn dns_query(name: &str, id: u16) -> Option<Vec<u8>> {
    let mut query = Vec::new();
    query.extend(id.to_be_bytes());
    // Recursiva, una pregunta.
    query.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.strip_suffix('.').unwrap_or(name).split('.') {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if label.is_empty() || label.len() > 63 || !label.bytes().all(plain) {
            return None;
        }
        query.push(label.len() as u8);
        query.extend(label.bytes());
    }
    // Fin del nombre, tipo A, clase IN.
    query.extend([0, 0, 1, 0, 1]);
    (query.len() <= 12 + 255 + 4).then_some(query)
}

/// Posición que sigue al nombre que empieza en `at`.
fn skip_name(data: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match *data.get(at)? {
            0 => return Some(at + 1),
            length if length & 0xC0 == 0xC0 => return Some(at + 2),
            length => at += 1 + usize::from(length),
        }
    }
}

/// `None` si no es la respuesta a `query`.
fn dns_answer(data: &[u8], query: &[u8]) -> Option<Result<[u8; 4], NetError>> {
    // Mismo identificador, es respuesta y repite la pregunta.
    if data.len() < query.len()
        || data[..2] != query[..2]
        || data[2] & 0x80 == 0
        || be16(data, 4) != 1
        || !data[12..query.len()].eq_ignore_ascii_case(&query[12..])
    {
        return None;
    }
    let find = || {
        let mut at = query.len();
        for _ in 0..be16(data, 6) {
            at = skip_name(data, at)?;
            let header = data.get(at..at + 10)?;
            let length = usize::from(be16(header, 8));
            let value = data.get(at + 10..at + 10 + length)?;
            if be16(header, 0) == 1 && be16(header, 2) == 1 && length == 4 {
                return value.first_chunk().copied();
            }
            at += 10 + length;
        }
        None
    };
    let found = (data[3] & 0x0F == 0).then(find).flatten();
    Some(found.ok_or(NetError::NoSuchName))
}

/// Un eco ICMP: los milisegundos que tarda la respuesta, como mucho un segundo.
pub fn ping(
    nic: &mut dyn Nic,
    config: &Config,
    target: [u8; 4],
    sequence: u16,
    clock: &mut dyn FnMut() -> u64,
) -> Result<u64, NetError> {
    let peer = mac_of(nic, config.ip, config.next_hop(target), clock)?;
    // Eco, identificador y secuencia, con 56 bytes de relleno.
    let mut icmp = [0; 64];
    icmp[0] = 8;
    icmp[4..6].copy_from_slice(b"Na");
    icmp[6..8].copy_from_slice(&sequence.to_be_bytes());
    let sum = checksum(&[&icmp]);
    icmp[2..4].copy_from_slice(&sum.to_be_bytes());
    let mut ip = [0; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((20 + icmp.len()) as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 1;
    ip[12..16].copy_from_slice(&config.ip);
    ip[16..20].copy_from_slice(&target);
    let sum = checksum(&[&ip]);
    ip[10..12].copy_from_slice(&sum.to_be_bytes());
    let frame = [&peer[..], &nic.mac(), &[8, 0], &ip, &icmp].concat();

    let mut received = vec![0; FRAME_MAX];
    let started = clock();
    nic.send(&frame);
    loop {
        let waited = clock() - started;
        if let Some(length) = nic.receive(&mut received) {
            let got = &received[..length.min(FRAME_MAX)];
            on_arp(nic, config.ip, got, target);
            if is_echo(got, target, sequence) {
                return Ok(waited);
            }
        }
        if waited >= RETRY_MS {
            return Err(NetError::Timeout);
        }
    }
}

fn is_echo(frame: &[u8], from: [u8; 4], sequence: u16) -> bool {
    let Some(packet) = frame.get(ETHERNET..).filter(|p| p.len() >= 28) else {
        return false;
    };
    let header = usize::from(packet[0] & 0x0F) * 4;
    let Some(icmp) = packet.get(header..header + 8) else {
        return false;
    };
    be16(frame, 12) == 0x0800
        && packet[9] == 1
        && packet[12..16] == from
        && icmp[0] == 0
        && icmp[4..6] == *b"Na"
        && be16(icmp, 6) == sequence
}

/// La primera dirección IPv4 de `name`.
pub fn resolve(
    nic: &mut dyn Nic,
    config: &Config,
    name: &str,
    id: u16,
    clock: &mut dyn FnMut() -> u64,
) -> Result<[u8; 4], NetError> {
    let server = config.dns.ok_or(NetError::NoSuchName)?;
    let query = dns_query(name, id).ok_or(NetError::NoSuchName)?;
    let peer = mac_of(nic, config.ip, config.next_hop(server), clock)?;
    let local_port = 49152 + id % 16000;
    let frame = udp(
        (nic.mac(), peer),
        (config.ip, server),
        (local_port, 53),
        &query,
    );
    exchange(
        nic,
        clock,
        |nic| nic.send(&frame),
        |nic, received| {
            on_arp(nic, config.ip, received, server);
            let (from, source, destination, data) = parse_udp(received)?;
            (from == server && source == 53 && destination == local_port)
                .then(|| dns_answer(data, &query))
                .flatten()
        },
    )?
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::VecDeque;

    const MAC: [u8; 6] = [2; 6];
    const ROUTER: [u8; 4] = [192, 168, 1, 1];
    const OURS: [u8; 4] = [192, 168, 1, 50];
    const DNS: [u8; 4] = [192, 168, 1, 2];

    /// Red de mentira con servidor DHCP y DNS.
    struct Network {
        queue: VecDeque<Vec<u8>>,
        silent: bool,
        refuse: bool,
        answers: Vec<u8>,
    }

    impl Network {
        fn new() -> Self {
            Self {
                queue: VecDeque::new(),
                silent: false,
                refuse: false,
                answers: Vec::new(),
            }
        }

        fn dhcp(&mut self, request: &[u8]) {
            let kind = match request[BOOTP + 6] {
                DISCOVER => OFFER,
                _ if self.refuse => NAK,
                _ => ACK,
            };
            let mut reply = request[..BOOTP].to_vec();
            reply[0] = 2;
            reply[16..20].copy_from_slice(&OURS);
            reply.extend(COOKIE);
            reply.extend([53, 1, kind, 0, 1, 4, 255, 255, 255, 0, 3, 4]);
            reply.extend(ROUTER);
            reply.extend([6, 4]);
            reply.extend(DNS);
            reply.extend([54, 4]);
            reply.extend(ROUTER);
            reply.push(255);
            self.queue
                .push_back(udp(([1; 6], MAC), (ROUTER, BROADCAST), (67, 68), &reply));
        }
    }

    impl Nic for Network {
        fn mac(&self) -> [u8; 6] {
            MAC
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
            if be16(frame, 12) == 0x0800 && frame[23] == 1 {
                let mut reply = frame.to_vec();
                reply[26..30].copy_from_slice(&frame[30..34]);
                reply[34] = 0;
                self.queue.push_back(reply);
                return;
            }
            if be16(frame, 12) == 0x0806 {
                let mut reply = MAC.to_vec();
                reply.extend([1; 6]);
                reply.extend([8, 6, 0, 1, 8, 0, 6, 4, 0, 2]);
                reply.extend([1; 6]);
                reply.extend(&frame[38..42]);
                reply.extend(MAC);
                reply.extend(OURS);
                self.queue.push_back(reply);
                return;
            }
            let (_, source, destination, data) = parse_udp(frame).unwrap();
            if destination == 67 {
                self.dhcp(data);
            } else if destination == 53 {
                let mut reply = data.to_vec();
                reply[2] = 0x81;
                reply[7] = u8::from(!self.answers.is_empty()) * 2;
                reply.extend(&self.answers);
                self.queue
                    .push_back(udp(([1; 6], MAC), (DNS, OURS), (53, source), &reply));
            }
        }
    }

    fn clock() -> impl FnMut() -> u64 {
        let mut now = 0;
        move || {
            now += 1;
            now
        }
    }

    const CONFIG: Config = Config {
        ip: OURS,
        mask: [255, 255, 255, 0],
        gateway: Some(ROUTER),
        dns: Some(DNS),
    };

    #[test]
    fn gets_an_address_by_dhcp() {
        let mut network = Network::new();
        assert_eq!(dhcp(&mut network, 7, &mut clock()), Ok(CONFIG));
        network.refuse = true;
        assert_eq!(dhcp(&mut network, 8, &mut clock()), Err(NetError::Refused));
        network.silent = true;
        assert_eq!(dhcp(&mut network, 9, &mut clock()), Err(NetError::Timeout));
    }

    #[test]
    fn resolves_a_name_after_an_alias() {
        let mut network = Network::new();
        // CNAME y después A, con nombres comprimidos.
        network.answers = vec![0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 2, 0xC0, 12];
        network
            .answers
            .extend([0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 93, 184, 0, 1]);
        let found = resolve(&mut network, &CONFIG, "repo.example", 5, &mut clock());
        assert_eq!(found, Ok([93, 184, 0, 1]));

        network.answers.clear();
        let none = resolve(&mut network, &CONFIG, "nada.example", 6, &mut clock());
        assert_eq!(none, Err(NetError::NoSuchName));
        for bad in ["", "a..b", "con espacio"] {
            let result = resolve(&mut network, &CONFIG, bad, 7, &mut clock());
            assert_eq!(result, Err(NetError::NoSuchName), "{bad}");
        }
    }

    #[test]
    fn measures_an_echo() {
        let mut network = Network::new();
        let found = ping(&mut network, &CONFIG, [8, 8, 8, 8], 3, &mut clock());
        assert!(found.is_ok(), "{found:?}");
        network.silent = true;
        let none = ping(&mut network, &CONFIG, DNS, 4, &mut clock());
        assert_eq!(none, Err(NetError::Timeout));
    }

    #[test]
    fn routes_outside_the_subnet_through_the_gateway() {
        assert_eq!(CONFIG.next_hop(DNS), DNS);
        assert_eq!(CONFIG.next_hop([8, 8, 8, 8]), ROUTER);
    }

    #[test]
    fn ignores_truncated_replies() {
        let query = dns_query("a.example", 1).unwrap();
        for length in 0..query.len() {
            assert_eq!(dns_answer(&query[..length], &query), None);
        }
        let frame = udp((MAC, MAC), (ROUTER, OURS), (67, 68), &[0; 300]);
        for length in 0..frame.len() {
            assert!(parse_udp(&frame[..length]).is_none());
        }
    }
}
