//! Servidor HTTP de los archivos de `/N/www`. Solo atiende `GET` y `HEAD` de
//! rutas sin trampas; avisa de cada petición al registro (proceso 1).
#![no_std]
#![no_main]

use nano_abi::web::{self, Refusal};
use nano_user::{REQUEST_BYTES, log, net_file, net_receive, net_reply, program, send};

program!(main);

const PAGE: &[u8] = b"<!doctype html><title>Nano OS</title><h1>Nano OS</h1>\n";
/// Más de un segmento.
static BIG: [u8; 3000] = [b'n'; 3000];

/// Cabecera y cuerpo en un búfer fijo.
struct Response {
    bytes: [u8; 4096],
    length: usize,
}

impl Response {
    fn new(status: &str, kind: &str) -> Self {
        let mut response = Response {
            bytes: [0; 4096],
            length: 0,
        };
        for part in [
            "HTTP/1.0 ",
            status,
            "\r\nContent-Type: ",
            kind,
            "\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        ] {
            response.push(part.as_bytes());
        }
        response
    }

    fn push(&mut self, data: &[u8]) {
        let end = (self.length + data.len()).min(self.bytes.len());
        self.bytes[self.length..end].copy_from_slice(&data[..end - self.length]);
        self.length = end;
    }

    fn head(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// Responde y dice el estado, para el registro.
fn answer(request: &[u8]) -> &'static str {
    let request = match web::parse(request) {
        Ok(request) => request,
        Err(refusal) => {
            let (status, line) = match refusal {
                Refusal::Bad => ("400 Bad Request", "http 400"),
                Refusal::Method => ("405 Method Not Allowed", "http 405"),
                Refusal::Forbidden => ("403 Forbidden", "http 403"),
            };
            let _ = net_reply(Response::new(status, "text/plain").head());
            return line;
        }
    };
    let found = Response::new("200 OK", web::content_type(request.path));
    // Para `HEAD` solo la cabecera, exista o no el archivo.
    if !request.head {
        let mut path = [0; web::PATH + 1];
        path[..request.path.len()].copy_from_slice(request.path.as_bytes());
        if net_file(found.head(), &path) {
            return "http 200";
        }
    }
    // Sin archivo: las páginas de siempre.
    let (mut response, body, line): (Response, &[u8], _) = match request.path {
        "" => (found, PAGE, "http 200"),
        "big" => (Response::new("200 OK", "text/plain"), &BIG, "http 200"),
        _ => {
            let missing = Response::new("404 Not Found", "text/plain");
            (missing, b"not found\n", "http 404")
        }
    };
    if !request.head {
        response.push(body);
    }
    let _ = net_reply(response.head());
    line
}

fn main(_pid: u64) -> u64 {
    let mut request = [0; REQUEST_BYTES];
    loop {
        let Ok(length) = net_receive(&mut request) else {
            log("no network");
            return 0;
        };
        // El cliente puede haber cerrado ya: no es un fallo del servidor.
        let status = answer(&request[..length]);
        let _ = send(1, status.as_bytes());
    }
}
