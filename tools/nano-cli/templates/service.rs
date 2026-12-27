#![no_std]
#![no_main]

use nano_sdk::{console, print, println};

nano_sdk::entry!(main);

/// El estado del servicio. Todavía en primer plano: ver README.md.
#[derive(Default)]
struct Service {
    handled: u32,
}

impl Service {
    fn handle(&mut self, request: &str) -> Result<(), &'static str> {
        match request {
            "status" => println!("running, {} requests", self.handled),
            "work" => self.handled += 1,
            _ => return Err("unknown request: status | work | stop"),
        }
        Ok(())
    }
}

fn main() -> u64 {
    let mut service = Service::default();
    let mut line = [0; 128];
    println!("started");
    loop {
        print!("service> ");
        match console::read_line(&mut line).map(str::trim) {
            Ok("stop") => break,
            Ok(request) => {
                if let Err(reason) = service.handle(request) {
                    println!("{reason}");
                }
            }
            Err(nano_sdk::Error::NoInput) => break,
            Err(error) => {
                println!("{error}");
                return 1;
            }
        }
    }
    println!("stopped");
    0
}
