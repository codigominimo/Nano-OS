//! security-ids e ips: ante un escaneo de puertos, deja de atender al origen un
//! rato.
#![no_std]
#![no_main]

use nano_abi::ids::Scans;
use nano_user::{block_source, log, program, security_probe};

program!(main);

const SECONDS: u64 = 60;

fn main(_pid: u64) -> u64 {
    let mut scans = Scans::default();
    log("intrusion detector ready");
    while let Some((source, port, at)) = security_probe() {
        if scans.probe(source, port, at) {
            log(match block_source(source, SECONDS) {
                true => "port scan: source blocked for 60 s",
                false => "port scan: source not blocked",
            });
        }
    }
    0
}
