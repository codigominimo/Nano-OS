//! security-ids: detecta escaneos de puertos. Solo analiza; bloquear lo pide
//! quien lo usa.

/// Orígenes vigilados a la vez.
const SOURCES: usize = 16;
/// Puertos cerrados distintos que delatan un escaneo.
pub const PORTS: usize = 8;
/// En cuántos segundos.
pub const WINDOW: u64 = 10;

#[derive(Clone, Copy, Default)]
struct Source {
    ip: u32,
    since: u64,
    ports: [u16; PORTS],
    seen: usize,
}

#[derive(Default)]
pub struct Scans([Source; SOURCES]);

impl Scans {
    /// Anota que `ip` llamó al puerto cerrado `port` en el segundo `at`. Verdadero
    /// si con eso son [`PORTS`] distintos; entonces se vuelve a empezar.
    pub fn probe(&mut self, ip: u32, port: u16, at: u64) -> bool {
        let index = match self.0.iter().position(|s| s.seen > 0 && s.ip == ip) {
            Some(index) => index,
            None => {
                // Un hueco libre o el más antiguo.
                let age = |i: &usize| (self.0[*i].seen > 0, self.0[*i].since);
                (0..SOURCES).min_by_key(age).unwrap_or(0)
            }
        };
        let source = &mut self.0[index];
        if source.seen == 0 || source.ip != ip || at.saturating_sub(source.since) >= WINDOW {
            *source = Source {
                ip,
                since: at,
                ..Source::default()
            };
        }
        if source.ports[..source.seen].contains(&port) {
            return false;
        }
        source.ports[source.seen] = port;
        source.seen += 1;
        let scan = source.seen == PORTS;
        if scan {
            source.seen = 0;
        }
        scan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_ports_from_one_source_in_a_short_time_are_a_scan() {
        let mut scans = Scans::default();
        for port in 1..PORTS as u16 {
            assert!(!scans.probe(1, port, 0));
            // Insistir en un puerto u otro origen no suman.
            assert!(!scans.probe(1, port, 0));
            assert!(!scans.probe(2, port, 0));
        }
        assert!(scans.probe(1, 80, 9));
        assert!(!scans.probe(1, 81, 9));
    }

    #[test]
    fn slow_probes_and_normal_traffic_are_not() {
        let mut scans = Scans::default();
        for port in 0..100 {
            assert!(!scans.probe(1, port, u64::from(port) * 2));
            assert!(!scans.probe(2, 80, u64::from(port)));
        }
    }
}
