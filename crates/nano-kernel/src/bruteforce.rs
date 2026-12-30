//! security-bruteforce: tras varios fallos seguidos hay que esperar, cada vez
//! más. La espera caduca sola: nadie queda bloqueado para siempre. Hay un solo
//! contador para todas las cuentas, así que probar otra no la esquiva.

use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// Fallos que no cuestan nada: equivocarse es normal.
const FREE: u64 = 5;
/// Segundos de la primera espera y de la más larga.
const FIRST: u64 = 2;
const LONGEST: u64 = 300;

pub struct Guard {
    failures: AtomicU64,
    /// Segundos encendido en que se puede volver a probar.
    until: AtomicU64,
}

impl Default for Guard {
    fn default() -> Self {
        Self::new()
    }
}

impl Guard {
    pub const fn new() -> Self {
        Guard {
            failures: AtomicU64::new(0),
            until: AtomicU64::new(0),
        }
    }

    /// Segundos que faltan para admitir otro intento.
    pub fn wait(&self, now: u64) -> u64 {
        self.until.load(SeqCst).saturating_sub(now)
    }

    pub fn failed(&self, now: u64) {
        let failures = self.failures.fetch_add(1, SeqCst) + 1;
        if failures >= FREE {
            let doubled = FIRST << (failures - FREE).min(16);
            self.until.store(now + doubled.min(LONGEST), SeqCst);
        }
    }

    pub fn succeeded(&self) {
        self.failures.store(0, SeqCst);
        self.until.store(0, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_after_five_failures_and_expire() {
        let guard = Guard::new();
        for _ in 0..4 {
            guard.failed(100);
        }
        assert_eq!(guard.wait(100), 0);
        guard.failed(100);
        assert_eq!(guard.wait(100), 2);
        guard.failed(102);
        assert_eq!(guard.wait(102), 4);
        assert_eq!(guard.wait(106), 0);
        for _ in 0..100 {
            guard.failed(200);
        }
        assert_eq!(guard.wait(200), LONGEST);
        guard.succeeded();
        assert_eq!(guard.wait(200), 0);
    }
}
