//! Teclado SPI de los MacBook, sobre el controlador SPI de Intel LPSS. Por
//! sondeo: no usa la línea de aviso. **Sin probar en ningún equipo.**

use crate::i2c::Registers;

const SSCR0: u32 = 0x00;
const SSCR1: u32 = 0x04;
const SSSR: u32 = 0x08;
const SSDR: u32 = 0x10;
// Registros privados de LPSS (Skylake y posteriores).
const RESETS: u32 = 0x204;
const CHIP_SELECT: u32 = 0x224;

const PACKET: usize = 256;

/// 8 bits, modo 0, a unos 8 MHz.
pub fn start(r: &mut impl Registers) {
    r.write(RESETS, 7);
    r.write(SSCR0, 0);
    r.write(SSCR1, 0);
    r.write(CHIP_SELECT, 3);
    r.write(SSCR0, 0x07 | 11 << 8 | 1 << 7);
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte), |c, _| {
            if c & 1 != 0 { c >> 1 ^ 0xA001 } else { c >> 1 }
        })
    })
}

/// Lee un paquete y, si es del teclado, lo da como informe de arranque.
pub fn poll(r: &mut impl Registers) -> Option<[u8; 8]> {
    let mut packet = [0_u8; PACKET];
    r.write(CHIP_SELECT, 1);
    let (mut sent, mut received) = (0, 0);
    let mut idle = 0_u32;
    while received < PACKET && idle < 100_000 {
        idle += 1;
        let status = r.read(SSSR);
        if sent < PACKET && sent < received + 8 && status & 1 << 2 != 0 {
            r.write(SSDR, 0);
            sent += 1;
        }
        if status & 1 << 3 != 0 {
            packet[received] = r.read(SSDR) as u8;
            received += 1;
            idle = 0;
        }
    }
    r.write(CHIP_SELECT, 3);
    if received < PACKET {
        return None;
    }
    keyboard(&packet)
}

/// Paquete de lectura (0x20) del teclado (1), con un mensaje 0x0110.
fn keyboard(packet: &[u8; PACKET]) -> Option<[u8; 8]> {
    if packet[..2] != [0x20, 0x01] || crc16(packet) != 0 {
        return None;
    }
    let message = &packet[8..254];
    if message[..2] != [0x10, 0x01] {
        return None;
    }
    let keys = &message[8..];
    let mut boot = [0; 8];
    boot[0] = keys[1];
    boot[2..].copy_from_slice(&keys[3..9]);
    Some(boot)
}
