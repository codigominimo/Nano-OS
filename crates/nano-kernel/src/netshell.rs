//! Las órdenes de red de la consola: `ip`, `ping`, `nslookup` y `wget`. Se
//! ejecutan de una vez: mientras duran, el sistema no atiende otra cosa.

use crate::files::Files;
use crate::net::Service;
use crate::net_client::{self, Endpoint};
use crate::netcfg::{self, Config};
use alloc::{string::String, vec, vec::Vec};
use core::fmt::Write;
use embedded_io::{Read, Write as _};
use nano_abi::tr;

/// Ctrl+C a mitad de una orden: el reloj salta y todos los plazos vencen.
struct Stop<'a> {
    asked: &'a mut dyn FnMut() -> bool,
    /// Lecturas del reloj desde que se pidió; 0, no se ha pedido.
    since: u64,
}

impl Stop<'_> {
    fn clock<'a>(&'a mut self, real: &'a mut dyn FnMut() -> u64) -> impl FnMut() -> u64 + 'a {
        move || {
            if self.since > 0 || (self.asked)() {
                self.since += 1;
            }
            // Cada vez más tarde: ni los datos que sigan llegando lo alargan.
            real() + (self.since << 32)
        }
    }
}

fn address(ip: [u8; 4]) -> String {
    let [a, b, c, d] = ip;
    alloc::format!("{a}.{b}.{c}.{d}")
}

fn literal(text: &str) -> Option<[u8; 4]> {
    let mut parts = text.split('.').map(|p| p.parse().ok());
    let found = [
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ];
    parts.next().is_none().then_some(found)
}

/// `http://host[:puerto][/ruta]`; el esquema se puede omitir.
fn url(text: &str) -> Option<(&str, u16, &str)> {
    if text.starts_with("https://") {
        return None;
    }
    let text = text.strip_prefix("http://").unwrap_or(text);
    let slash = text.find('/').unwrap_or(text.len());
    let (server, path) = text.split_at(slash);
    let (host, port) = match server.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (server, 80),
    };
    let path = if path.is_empty() { "/" } else { path };
    (!host.is_empty()).then_some((host, port, path))
}

/// El cuerpo de una respuesta 200; si no, la línea de estado.
fn body(response: &[u8]) -> Result<&[u8], String> {
    let end = response.windows(4).position(|w| w == b"\r\n\r\n");
    let head = &response[..end.unwrap_or(response.len())];
    let status = head.split(|&b| b == b'\r').next().unwrap_or_default();
    let status = String::from_utf8_lossy(status).into_owned();
    match end {
        Some(end) if status.split(' ').nth(1) == Some("200") => Ok(&response[end + 4..]),
        _ => Err(status),
    }
}

fn lookup(
    service: &mut Service,
    stop: &mut Stop,
    config: &Config,
    host: &str,
) -> Result<[u8; 4], String> {
    if let Some(ip) = literal(host) {
        return Ok(ip);
    }
    let (nic, clock) = service.parts();
    let mut clock = stop.clock(clock);
    let id = clock() as u16;
    netcfg::resolve(nic, config, host, id, &mut clock)
        .map_err(|_| alloc::format!("{host}: {}", tr!("unknown host", "nombre desconocido")))
}

fn ip(service: &mut Service, out: &mut dyn Write) {
    let config = service.config();
    let [a, b, c, d, e, f] = service.parts().0.mac();
    let prefix = u32::from_be_bytes(config.mask).count_ones();
    let _ = writeln!(
        out,
        "eth0: link/ether {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}"
    );
    let _ = writeln!(out, "    inet {}/{prefix}", address(config.ip));
    if let Some(gateway) = config.gateway {
        let _ = writeln!(out, "default via {}", address(gateway));
    }
    if let Some(dns) = config.dns {
        let _ = writeln!(out, "nameserver {}", address(dns));
    }
}

fn ping(
    service: &mut Service,
    stop: &mut Stop,
    words: &[&str],
    out: &mut dyn Write,
) -> Result<(), String> {
    let (count, host) = match words {
        [host] => (4, *host),
        ["-c", count, host] => (count.parse().map_err(|_| String::new())?, *host),
        _ => return Err(String::new()),
    };
    let config = service.config();
    let target = lookup(service, stop, &config, host)?;
    let _ = writeln!(out, "PING {host} ({})", address(target));
    let mut answered = 0;
    for sequence in 1..=count {
        let (nic, clock) = service.parts();
        let mut clock = stop.clock(clock);
        let answer = netcfg::ping(nic, &config, target, sequence, &mut clock);
        drop(clock);
        if stop.since > 0 {
            return Ok(());
        }
        match answer {
            Ok(ms) => {
                answered += 1;
                let from = address(target);
                let _ = writeln!(
                    out,
                    "64 bytes from {from}: icmp_seq={sequence} time={ms} ms"
                );
            }
            Err(_) => {
                let _ = writeln!(out, "icmp_seq={sequence} timeout");
            }
        }
    }
    let _ = writeln!(out, "{count} packets transmitted, {answered} received");
    Ok(())
}

fn wget(
    service: &mut Service,
    stop: &mut Stop,
    files: &mut Files,
    words: &[&str],
    out: &mut dyn Write,
) -> Result<(), String> {
    let (name, source) = match words {
        [source] => (None, *source),
        ["-O", name, source] => (Some(*name), *source),
        _ => return Err(String::new()),
    };
    let (host, port, path) = url(source)
        .ok_or_else(|| String::from(tr!("only http:// addresses", "solo direcciones http://")))?;
    let config = service.config();
    let server = lookup(service, stop, &config, host)?;
    let endpoint = Endpoint {
        network: config,
        server,
        port,
    };
    let local_port = service.local_port();
    let (nic, clock) = service.parts();
    let mut clock = stop.clock(clock);
    let failed = |e: net_client::FetchError| alloc::format!("{host}: {e}");
    let mut stream = net_client::connect(nic, &endpoint, local_port, &mut clock).map_err(failed)?;
    let request = alloc::format!("GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(failed)?;
    stream.flush().map_err(failed)?;
    let mut response = Vec::new();
    let mut piece = vec![0; 4096];
    loop {
        let length = stream.read(&mut piece).map_err(failed)?;
        if length == 0 {
            break;
        }
        response
            .try_reserve(length)
            .map_err(|_| String::from(tr!("out of memory", "no hay memoria")))?;
        response.extend_from_slice(&piece[..length]);
    }
    stream.close();
    let data = body(&response)?;
    if name == Some("-") {
        for &byte in data.iter().filter(|&&b| b != b'\r') {
            let shown = match byte {
                b'\n' | b'\t' | b' '..=b'~' => char::from(byte),
                _ => '.',
            };
            let _ = out.write_char(shown);
        }
        return Ok(());
    }
    let last = path.split('?').next().unwrap_or_default();
    let last = last.rsplit('/').next().filter(|n| !n.is_empty());
    let name = name.or(last).unwrap_or("index.html");
    files
        .save(name, data)
        .map_err(|e| alloc::format!("{name}: {}", e.explain()))?;
    let _ = writeln!(out, "'{name}' saved [{}]", data.len());
    Ok(())
}

/// Ejecuta `line`; sin tarjeta con dirección, lo dice.
pub fn run(
    service: Option<&mut Service>,
    files: &mut Files,
    line: &[u8],
    interrupted: &mut dyn FnMut() -> bool,
    out: &mut dyn Write,
) {
    let line = core::str::from_utf8(line).unwrap_or_default();
    let words: Vec<&str> = line.split_ascii_whitespace().collect();
    let Some((&order, words)) = words.split_first() else {
        return;
    };
    let Some(service) = service else {
        files.status = 1;
        let _ = writeln!(out, "{order}: {}", tr!("no network", "sin red"));
        return;
    };
    let mut stop = Stop {
        asked: interrupted,
        since: 0,
    };
    let stop = &mut stop;
    let result = match order {
        "ip" => {
            ip(service, out);
            Ok(())
        }
        "nslookup" => match words {
            [host] => {
                let config = service.config();
                lookup(service, stop, &config, host).map(|found| {
                    let _ = writeln!(out, "Name: {host}\nAddress: {}", address(found));
                })
            }
            _ => Err(String::new()),
        },
        "ping" => ping(service, stop, words, out),
        "wget" => wget(service, stop, files, words, out),
        _ => Err(String::new()),
    };
    // Detenida: lo que fallase al cortar no se cuenta.
    if stop.since > 0 {
        files.status = 130;
        let _ = writeln!(out, "^C");
        return;
    }
    if let Err(problem) = result {
        files.status = 1;
        let _ = if problem.is_empty() {
            let usage = crate::shell::COMMANDS.iter().find(|c| c.0 == order);
            let usage = usage.map_or(order, |c| c.1);
            writeln!(out, "{}: {usage}", tr!("usage", "uso"))
        } else {
            writeln!(out, "{order}: {problem}")
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses_and_responses() {
        assert_eq!(url("http://a.b:8000/x/y"), Some(("a.b", 8000, "/x/y")));
        assert_eq!(url("10.0.2.2"), Some(("10.0.2.2", 80, "/")));
        assert_eq!(url("https://a.b"), None);
        assert_eq!(url("http://:80/"), None);
        assert_eq!(literal("10.0.2.2"), Some([10, 0, 2, 2]));
        assert_eq!(literal("10.0.2"), None);
        assert_eq!(literal("a.b.c.d"), None);
        let ok = b"HTTP/1.0 200 OK\r\nA: b\r\n\r\nhello";
        assert_eq!(body(ok), Ok(&b"hello"[..]));
        let missing = b"HTTP/1.0 404 Not Found\r\n\r\n";
        assert_eq!(body(missing), Err("HTTP/1.0 404 Not Found".into()));
    }
}
