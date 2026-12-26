//! Servidor HTTP de contenido estático. Avisa de cada petición al registro
//! (proceso 1).
#![no_std]
#![no_main]

use nano_user::{REQUEST_BYTES, log, net_receive, net_reply, program, send};

program!(main);

const PAGE: &[u8] = b"HTTP/1.0 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
Connection: close\r\n\r\n<!doctype html><title>Nano OS</title><h1>Nano OS</h1>\n";

const NOT_FOUND: &[u8] = b"HTTP/1.0 404 Not Found\r\nContent-Type: text/plain\r\n\
Connection: close\r\n\r\nnot found\n";

const BIG_HEADER: &[u8] = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\
Connection: close\r\n\r\n";
/// Más de un segmento.
const BIG: usize = 3000;

/// Cabecera seguida de `BIG` letras.
const fn big() -> [u8; BIG_HEADER.len() + BIG] {
    let mut out = [b'n'; BIG_HEADER.len() + BIG];
    let mut i = 0;
    while i < BIG_HEADER.len() {
        out[i] = BIG_HEADER[i];
        i += 1;
    }
    out
}

static BIG_RESPONSE: [u8; BIG_HEADER.len() + BIG] = big();

fn main(_pid: u64) -> u64 {
    let mut request = [0; REQUEST_BYTES];
    loop {
        let Ok(length) = net_receive(&mut request) else {
            log("no network");
            return 0;
        };
        let request = &request[..length];
        let (response, status): (&[u8], &[u8]) = if request.starts_with(b"GET / ") {
            (PAGE, b"http 200")
        } else if request.starts_with(b"GET /big ") {
            (&BIG_RESPONSE, b"http 200")
        } else {
            (NOT_FOUND, b"http 404")
        };
        // El cliente puede haber cerrado ya: no es un fallo del servidor.
        let _ = net_reply(response);
        let _ = send(1, status);
    }
}
