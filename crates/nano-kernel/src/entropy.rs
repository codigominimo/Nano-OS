//! Aleatoriedad para TLS. Las fuentes (RDRAND, virtio-rng) se mezclan en un
//! estado y de él salen los números con SHA-256. Sin ninguna fuente no hay
//! claves: la descarga falla.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use sha2::{Digest, Sha256};

static POOL: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static COUNT: AtomicU64 = AtomicU64::new(0);
static SEEDED: AtomicBool = AtomicBool::new(false);

fn mix(label: u8, data: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for word in &POOL {
        hash.update(word.load(SeqCst).to_le_bytes());
    }
    hash.update([label]);
    hash.update(data);
    hash.finalize().into()
}

/// Añade bytes de una fuente física.
pub fn add(data: &[u8]) {
    if data.is_empty() {
        return;
    }
    for (word, bytes) in POOL.iter().zip(mix(0, data).as_chunks::<8>().0) {
        word.store(u64::from_le_bytes(*bytes), SeqCst);
    }
    SEEDED.store(true, SeqCst);
}

pub fn ready() -> bool {
    SEEDED.load(SeqCst)
}

/// Solo se usa después de comprobar `ready`.
pub struct Rng;

impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 {
        self.next_u64() as u32
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(32) {
            let block = mix(1, &COUNT.fetch_add(1, SeqCst).to_le_bytes());
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
    }

    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(out);
        Ok(())
    }
}

impl rand_core::CryptoRng for Rng {}
