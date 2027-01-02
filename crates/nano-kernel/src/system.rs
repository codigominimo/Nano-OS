//! Lo que la consola cuenta del sistema: el registro del kernel y la hora.

use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

/// Como en Linux, el registro es circular: lo más viejo se pierde.
const LOG_BYTES: usize = 64 * 1024;

pub(crate) struct Ring {
    bytes: [AtomicU8; LOG_BYTES],
    /// Bytes escritos desde el arranque.
    written: AtomicUsize,
    /// Cuánto de `"NANO "` lleva la línea; [`OTHER`] si no es del kernel.
    matched: AtomicUsize,
}

const PREFIX: &[u8] = b"NANO ";
const OTHER: usize = usize::MAX;

impl Ring {
    pub(crate) const fn new() -> Self {
        Ring {
            bytes: [const { AtomicU8::new(0) }; LOG_BYTES],
            written: AtomicUsize::new(0),
            matched: AtomicUsize::new(0),
        }
    }

    fn push(&self, byte: u8) {
        let at = self.written.fetch_add(1, Ordering::Relaxed);
        self.bytes[at % LOG_BYTES].store(byte, Ordering::Relaxed);
    }

    pub(crate) fn store(&self, text: &str) {
        text.bytes().for_each(|byte| self.push(byte));
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.read()).into_owned()
    }

    /// Se guardan las líneas que empiezan por `NANO `: el resto de lo que sale
    /// por el puerto serie es la consola.
    fn append(&self, text: &[u8]) {
        let mut matched = self.matched.load(Ordering::Relaxed);
        for &byte in text {
            if matched < PREFIX.len() {
                matched = if byte == PREFIX[matched] {
                    matched + 1
                } else {
                    OTHER
                };
                if matched == PREFIX.len() {
                    PREFIX.iter().for_each(|&b| self.push(b));
                }
            } else if matched != OTHER {
                self.push(byte);
            }
            if byte == b'\n' {
                matched = 0;
            }
        }
        self.matched.store(matched, Ordering::Relaxed);
    }

    fn read(&self) -> Vec<u8> {
        let written = self.written.load(Ordering::Relaxed);
        let start = written.saturating_sub(LOG_BYTES);
        let kept = (start..written).map(|at| self.bytes[at % LOG_BYTES].load(Ordering::Relaxed));
        kept.collect()
    }
}

static LOG: Ring = Ring::new();

/// Lo que la plataforma escribe por su consola.
pub fn log(text: &str) {
    // Los colores son para la pantalla: el registro se queda con el texto.
    let mut parts = text.split('\x1b');
    LOG.append(parts.next().unwrap_or_default().as_bytes());
    for part in parts {
        let after = part.split_once('m').map_or(part, |p| p.1);
        LOG.append(after.as_bytes());
    }
}

/// El registro del kernel.
pub fn messages() -> String {
    String::from_utf8_lossy(&LOG.read()).replace('\r', "")
}
static EPOCH: AtomicU64 = AtomicU64::new(0);
static UPTIME: AtomicU64 = AtomicU64::new(0);

/// La hora del reloj de la máquina (segundos desde 1970, 0 si no hay) y los que
/// lleva encendida. La plataforma la pone al día antes de cada tecla.
pub fn set_clock(epoch: u64, uptime: u64) {
    EPOCH.store(epoch, Ordering::Relaxed);
    UPTIME.store(uptime, Ordering::Relaxed);
}

/// Segundos desde 1970 de una fecha civil (Howard Hinnant, `days_from_civil`).
pub fn epoch(year: u64, month: u64, day: u64, hour: u64, minute: u64, second: u64) -> u64 {
    let year = year - u64::from(month <= 2);
    let of_era = year % 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = year / 400 * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    (days - 719_468) * 86_400 + hour * 3600 + minute * 60 + second
}

/// `Thu Jan  1 00:00:00 UTC 1970`.
fn date_of(epoch: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (days, time) = (epoch / 86_400, epoch % 86_400);
    // `civil_from_days`.
    let z = days + 719_468;
    let of_era = z % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + z / 146_097 * 400 + u64::from(month <= 2);
    format!(
        "{} {} {day:2} {:02}:{:02}:{:02} UTC {year}",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize - 1],
        time / 3600,
        time / 60 % 60,
        time % 60,
    )
}

pub fn date() -> Option<String> {
    let epoch = EPOCH.load(Ordering::Relaxed);
    (epoch != 0).then(|| date_of(epoch))
}

pub fn uptime_seconds() -> u64 {
    UPTIME.load(Ordering::Relaxed)
}

pub fn uptime() -> String {
    let seconds = uptime_seconds();
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    format!("up {hours}:{minutes:02}:{:02}", seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_kernel_lines() {
        let ring = Ring::new();
        ring.append(b"NANO boot\r\nnano> NANO not\nNA");
        ring.append(b"NO heap=ok\nNANOX\n");
        assert_eq!(ring.read(), b"NANO boot\r\nNANO heap=ok\n");
    }

    #[test]
    fn converts_dates() {
        assert_eq!(date_of(0), "Thu Jan  1 00:00:00 UTC 1970");
        let when = epoch(2024, 2, 29, 23, 59, 58);
        assert_eq!(when, 1_709_251_198);
        assert_eq!(date_of(when), "Thu Feb 29 23:59:58 UTC 2024");
    }
}
