//! security-audit: los eventos de seguridad, en memoria. Ocupa un tamaño fijo y
//! anotar nunca reserva memoria ni espera.
//!
//! Lo repetido seguido se cuenta en una sola entrada; al llenarse se pierden
//! las más antiguas y se dice cuántas.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering::SeqCst};
use nano_abi::tr;

/// Entradas que caben (32 bytes cada una).
pub const CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Un servicio pidió una llamada que no declara; `value` es la llamada.
    ServiceDenied = 1,
    /// Un servicio escribió a quien no debe; `value` es el destino.
    SendDenied = 2,
    /// Una aplicación pidió algo sin permiso; `value` es la llamada.
    AppDenied = 3,
    /// Contraseña equivocada en `login`.
    LoginFailed = 4,
    /// Contraseña equivocada en `su`.
    SuFailed = 5,
    /// Los permisos de un archivo o carpeta no lo dejan.
    FileDenied = 6,
    /// Intento de contraseña durante la espera; `value` son los segundos.
    LoginBlocked = 7,
    /// Conexión a un puerto que nadie ha declarado; `value` es el origen.
    PortBlocked = 8,
    /// Demasiadas conexiones desde un origen.
    RateLimited = 9,
    /// Conexión lenta cortada para atender a otra.
    SlowDropped = 10,
}

impl Kind {
    fn from(code: u64) -> Option<Kind> {
        [
            Kind::ServiceDenied,
            Kind::SendDenied,
            Kind::AppDenied,
            Kind::LoginFailed,
            Kind::SuFailed,
            Kind::FileDenied,
            Kind::LoginBlocked,
            Kind::PortBlocked,
            Kind::RateLimited,
            Kind::SlowDropped,
        ]
        .into_iter()
        .find(|&kind| kind as u64 == code)
    }

    fn name(self) -> &'static str {
        match self {
            Kind::ServiceDenied => "service-denied",
            Kind::SendDenied => "send-denied",
            Kind::AppDenied => "app-denied",
            Kind::LoginFailed => "login-failed",
            Kind::SuFailed => "su-failed",
            Kind::FileDenied => "file-denied",
            Kind::LoginBlocked => "login-blocked",
            Kind::PortBlocked => "port-blocked",
            Kind::RateLimited => "rate-limited",
            Kind::SlowDropped => "slow-dropped",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// Segundos encendido la primera vez.
    pub at: u64,
    pub kind: Kind,
    /// 0 si no lo causa un proceso.
    pub pid: u32,
    pub value: u64,
    /// Veces seguidas.
    pub count: u64,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Event {
            at,
            kind,
            pid,
            value,
            count,
        } = *self;
        let kind = kind.name();
        write!(
            f,
            "time={at}s type={kind} pid={pid} value={value} count={count}"
        )
    }
}

pub struct Log<const N: usize> {
    /// `at`, `kind | pid << 32`, `value` y `count`.
    slots: [[AtomicU64; 4]; N],
    /// Entradas escritas desde el arranque.
    written: AtomicU64,
}

impl<const N: usize> Default for Log<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Log<N> {
    pub const fn new() -> Self {
        Log {
            slots: [const { [const { AtomicU64::new(0) }; 4] }; N],
            written: AtomicU64::new(0),
        }
    }

    pub fn emit(&self, at: u64, kind: Kind, pid: u32, value: u64) {
        let written = self.written.load(SeqCst);
        let who = kind as u64 | u64::from(pid) << 32;
        if written > 0 {
            let last = &self.slots[(written - 1) as usize % N];
            if last[1].load(SeqCst) == who && last[2].load(SeqCst) == value {
                last[3].fetch_add(1, SeqCst);
                return;
            }
        }
        let slot = &self.slots[written as usize % N];
        for (word, new) in slot.iter().zip([at, who, value, 1]) {
            word.store(new, SeqCst);
        }
        self.written.store(written + 1, SeqCst);
    }

    /// Entradas que ya no están.
    pub fn lost(&self) -> u64 {
        self.written.load(SeqCst).saturating_sub(N as u64)
    }

    /// De la más antigua a la más reciente.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        (self.lost()..self.written.load(SeqCst)).filter_map(|index| {
            let [at, who, value, count] =
                core::array::from_fn(|i| self.slots[index as usize % N][i].load(SeqCst));
            Some(Event {
                at,
                kind: Kind::from(who & 0xFFFF_FFFF)?,
                pid: (who >> 32) as u32,
                value,
                count,
            })
        })
    }

    pub fn report(&self, out: &mut dyn Write) -> fmt::Result {
        if self.lost() > 0 {
            let lost = self.lost();
            writeln!(
                out,
                "{}: {lost}",
                tr!("older events lost", "eventos antiguos perdidos")
            )?;
        }
        if self.written.load(SeqCst) == 0 {
            return writeln!(
                out,
                "{}",
                tr!("no security events", "sin eventos de seguridad")
            );
        }
        self.events().try_for_each(|event| writeln!(out, "{event}"))
    }
}

/// El registro del sistema.
pub static LOG: Log<CAPACITY> = Log::new();

/// Anota en el registro del sistema algo que no causa un proceso.
pub fn record(kind: Kind) {
    record_value(kind, 0);
}

pub fn record_value(kind: Kind, value: u64) {
    LOG.emit(crate::system::uptime_seconds(), kind, 0, value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::String, vec::Vec};

    #[test]
    fn repeats_are_counted_in_one_entry() {
        let log = Log::<4>::new();
        for _ in 0..1000 {
            log.emit(1, Kind::LoginFailed, 0, 0);
        }
        let events: Vec<_> = log.events().collect();
        assert_eq!((events.len(), events[0].count, log.lost()), (1, 1000, 0));
    }

    #[test]
    fn a_flood_keeps_the_newest_and_counts_the_lost() {
        let log = Log::<4>::new();
        for value in 0..10 {
            log.emit(value, Kind::ServiceDenied, 7, value);
        }
        let values: Vec<_> = log.events().map(|e| (e.value, e.pid)).collect();
        assert_eq!(values, [(6, 7), (7, 7), (8, 7), (9, 7)]);
        assert_eq!(log.lost(), 6);
        let mut text = String::new();
        log.report(&mut text).unwrap();
        assert!(text.contains("type=service-denied pid=7 value=9 count=1"));
    }
}
