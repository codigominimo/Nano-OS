//! Mapa de bits sobre memoria prestada; base de los asignadores de marcos y heap.
//! Un bit a 1 significa ocupado.

pub(crate) struct Bitmap<'a>(&'a mut [u64]);

impl<'a> Bitmap<'a> {
    /// Empieza con todo ocupado: solo se libera lo que se declare disponible.
    pub fn filled(words: &'a mut [u64]) -> Self {
        words.fill(u64::MAX);
        Self(words)
    }

    /// Empieza con todo libre.
    pub fn cleared(words: &'a mut [u64]) -> Self {
        words.fill(0);
        Self(words)
    }

    pub fn len(&self) -> usize {
        self.0.len() * 64
    }

    pub fn get(&self, index: usize) -> bool {
        self.0[index / 64] & (1 << (index % 64)) != 0
    }

    pub fn set(&mut self, index: usize, used: bool) {
        let bit = 1 << (index % 64);
        if used {
            self.0[index / 64] |= bit;
        } else {
            self.0[index / 64] &= !bit;
        }
    }

    /// Primer tramo de `count` bits libres cuyo inicio es múltiplo de `align`.
    pub fn find_free(&self, count: usize, align: usize) -> Option<usize> {
        let align = align.max(1);
        let mut start: usize = 0;
        while count != 0 && start.checked_add(count)? <= self.len() {
            // Las palabras llenas se saltan de una vez.
            if self.0[start / 64] == u64::MAX {
                start = (start / 64 + 1) * 64;
                start = start.next_multiple_of(align);
                continue;
            }
            match (start..start + count).find(|&i| self.get(i)) {
                None => return Some(start),
                Some(used) => start = (used + 1).next_multiple_of(align),
            }
        }
        None
    }
}
