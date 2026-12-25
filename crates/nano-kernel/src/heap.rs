//! Contabilidad del heap: bloques de 32 bytes en un mapa de bits. Trabaja con
//! desplazamientos, así que no necesita `unsafe`; quien lo usa suma la base.

use crate::bitmap::Bitmap;

pub const BLOCK: usize = 32;
/// La base del heap está alineada a página; no se puede garantizar más.
pub const MAX_ALIGN: usize = 4096;

pub struct HeapMap<'a> {
    used: Bitmap<'a>,
    used_blocks: usize,
}

impl<'a> HeapMap<'a> {
    /// Gestiona `words.len() * 64 * BLOCK` bytes.
    pub fn new(words: &'a mut [u64]) -> Self {
        Self {
            used: Bitmap::cleared(words),
            used_blocks: 0,
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_blocks * BLOCK
    }

    /// Desplazamiento de un bloque de `size` bytes, o `None` si no cabe.
    pub fn alloc(&mut self, size: usize, align: usize) -> Option<usize> {
        if align > MAX_ALIGN {
            return None;
        }
        let count = size.div_ceil(BLOCK);
        let first = self.used.find_free(count, align.div_ceil(BLOCK))?;
        for index in first..first + count {
            self.used.set(index, true);
        }
        self.used_blocks += count;
        Some(first * BLOCK)
    }

    /// `false` si el tramo no estaba asignado por completo (no se toca nada).
    pub fn free(&mut self, offset: usize, size: usize) -> bool {
        let (first, count) = (offset / BLOCK, size.div_ceil(BLOCK));
        let valid = offset.is_multiple_of(BLOCK)
            && first
                .checked_add(count)
                .is_some_and(|end| end <= self.used.len())
            && (first..first + count).all(|i| self.used.get(i));
        if valid {
            for index in first..first + count {
                self.used.set(index, false);
            }
            self.used_blocks -= count;
        }
        valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocates_frees_and_reuses() {
        let mut words = [0; 2];
        let mut heap = HeapMap::new(&mut words);
        assert_eq!(heap.alloc(1, 1), Some(0));
        assert_eq!(heap.alloc(33, 8), Some(32));
        assert_eq!(heap.used_bytes(), 96);
        assert!(heap.free(0, 1));
        assert!(!heap.free(0, 1));
        assert_eq!(heap.alloc(32, 32), Some(0));
    }

    #[test]
    fn respects_alignment() {
        let mut words = [0; 4];
        let mut heap = HeapMap::new(&mut words);
        heap.alloc(1, 1).unwrap();
        assert_eq!(heap.alloc(8, 256), Some(256));
        assert_eq!(heap.alloc(8, 8192), None);
    }

    #[test]
    fn exhaustion_is_reported_and_recoverable() {
        let mut words = [0; 1];
        let mut heap = HeapMap::new(&mut words);
        assert_eq!(heap.alloc(65 * BLOCK, 1), None);
        assert_eq!(heap.alloc(64 * BLOCK, 1), Some(0));
        assert_eq!(heap.alloc(1, 1), None);
        assert!(heap.free(0, 64 * BLOCK));
        assert_eq!(heap.used_bytes(), 0);
        assert_eq!(heap.alloc(1, 1), Some(0));
    }
}
