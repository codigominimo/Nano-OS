//! `STATE`: qué sistema arranca. Es un sector del disco, al final de la
//! partición del cargador. Lo comparten el cargador y el kernel: solo usa
//! `core`.

/// Sector dentro de la partición del cargador, fuera de su volumen.
pub const SECTOR_IN_ESP: u64 = 2047;
pub const BYTES: usize = 512;
const MAGIC: &[u8; 8] = b"NANOSTAT";
const NONE: u8 = 0xFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Sistema fijo: 0 es A y 1 es B.
    pub active: u8,
    /// Sistema que está a prueba.
    pub candidate: Option<u8>,
    /// El cargador ya intentó arrancar el candidato.
    pub tried: bool,
}

/// FNV-1a: detecta un sector a medias o ajeno.
fn sum(data: &[u8]) -> u32 {
    data.iter().fold(0x811C_9DC5, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

impl State {
    pub fn encode(&self) -> [u8; BYTES] {
        let mut sector = [0; BYTES];
        sector[..8].copy_from_slice(MAGIC);
        sector[8] = self.active;
        sector[9] = self.candidate.unwrap_or(NONE);
        sector[10] = u8::from(self.tried);
        let check = sum(&sector[..11]);
        sector[11..15].copy_from_slice(&check.to_le_bytes());
        sector
    }

    pub fn decode(sector: &[u8; BYTES]) -> Option<Self> {
        let valid = &sector[..8] == MAGIC
            && sector[11..15] == sum(&sector[..11]).to_le_bytes()
            && sector[8] < 2
            && (sector[9] < 2 || sector[9] == NONE);
        valid.then(|| State {
            active: sector[8],
            candidate: (sector[9] != NONE).then_some(sector[9]),
            tried: sector[10] != 0,
        })
    }
}

/// Lo que hace el cargador: qué arrancar, qué escribir antes y si es una
/// prueba. Un candidato se prueba una sola vez.
pub fn choose(state: State) -> (u8, Option<State>, bool) {
    let dropped = State {
        candidate: None,
        tried: false,
        ..state
    };
    match state.candidate {
        Some(candidate) if !state.tried => (
            candidate,
            Some(State {
                tried: true,
                ..state
            }),
            true,
        ),
        // Se probó y no llegó a confirmarse.
        Some(_) => (state.active, Some(dropped), false),
        None => (state.active, None, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_and_rejects_damage() {
        let state = State {
            active: 1,
            candidate: Some(0),
            tried: true,
        };
        let mut sector = state.encode();
        assert_eq!(State::decode(&sector), Some(state));
        sector[8] = 0;
        assert_eq!(State::decode(&sector), None);
        assert_eq!(State::decode(&[0; BYTES]), None);
    }

    #[test]
    fn tries_a_candidate_only_once() {
        let staged = State {
            active: 0,
            candidate: Some(1),
            tried: false,
        };
        let (slot, written, trial) = choose(staged);
        assert_eq!((slot, trial), (1, true));
        let (slot, written, trial) = choose(written.unwrap());
        assert_eq!((slot, trial), (0, false));
        assert_eq!(choose(written.unwrap()), (0, None, false));
    }
}
