//! Carga de un programa página a página, según las toca: no hace falta que
//! quepa en memoria. Lo que no se escribe se puede descartar y volver a leer.

use crate::audit::{self, Kind};
use crate::files::Files;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::{string::String, vec::Vec};
use nano_abi::{HEAP_BASE, HEAP_END};
use nano_pkg::elf::Segment;
use nano_pkg::exec::{self, Reject};
use sha2::{Digest, Sha256};

const PAGE: u64 = 4096;
/// Lo que se lee del disco de una vez, y lo que se mira para las cabeceras.
const AHEAD: u64 = 64 * 1024;

/// El espacio de direcciones de un proceso, como lo ve el paginador.
pub trait Space {
    fn mapped(&mut self, page: u64) -> bool;
    /// Un marco libre, si queda memoria.
    fn fresh(&mut self) -> Option<u64>;
    fn unmap(&mut self, page: u64);
    /// La memoria que aún se puede dar.
    fn available(&mut self) -> u64;
    /// Devuelve marcos ya sin mapear.
    fn release(&mut self, frames: &BTreeSet<u64>);
    /// Los 4096 bytes de un marco.
    fn bytes(&mut self, frame: u64) -> &mut [u8];
    fn map(&mut self, page: u64, frame: u64, write: bool, execute: bool) -> bool;
}

/// Un ejecutable que sigue en el disco.
pub struct Program {
    /// El archivo que lo contiene y dónde empieza dentro de él.
    pub path: String,
    offset: u64,
    length: u64,
    pub entry: u64,
    segments: Vec<Segment>,
    /// Último trozo leído y dónde empieza.
    ahead: (u64, Vec<u8>),
    /// El resumen de cada trozo de un programa firmado; vacío si no se exige.
    sums: Vec<[u8; 32]>,
    /// Páginas sin escritura ya cargadas: (dirección, marco), la más vieja
    /// primero.
    resident: VecDeque<(u64, u64)>,
    /// La memoria pedida y sus páginas ya tocadas: dirección y marco.
    heap: u64,
    used: BTreeMap<u64, u64>,
}

impl Program {
    /// Comprueba las cabeceras del ejecutable de `length` bytes que hay en
    /// `path` a partir de `offset`, sin leer el resto.
    pub fn open(
        files: &mut Files,
        path: String,
        offset: u64,
        length: u64,
        machine: u16,
        // Cuántos bytes del principio se firmaron y su resumen.
        signed: Option<(u64, [u8; 32])>,
    ) -> Result<Program, Reject> {
        let mut program = Program {
            path,
            offset,
            length,
            entry: 0,
            segments: Vec::new(),
            ahead: (0, Vec::new()),
            sums: Vec::new(),
            resident: VecDeque::new(),
            heap: 0,
            used: BTreeMap::new(),
        };
        if let Some((body, digest)) = signed {
            program.seal(files, body, &digest).ok_or(Reject::Format)?;
        }
        let mut read = |from: u64, size: usize| {
            let mut data = alloc::vec![0; size.min(length.saturating_sub(from) as usize)];
            program.read(files, from, &mut data)?;
            Some(data)
        };
        let head = read(0, length.min(AHEAD) as usize).ok_or(Reject::Format)?;
        let (entry, segments) = exec::check_head(&head, length, machine, &mut read)?;
        (program.entry, program.segments) = (entry, segments);
        Ok(program)
    }

    /// Anota el resumen de cada trozo y comprueba que, juntos, sus primeros
    /// `body` bytes son los firmados.
    fn seal(&mut self, files: &mut Files, body: u64, expected: &[u8; 32]) -> Option<()> {
        let mut whole = Sha256::new();
        let mut sums = Vec::new();
        let mut at = 0;
        while at < self.length {
            let size = (self.length - at).min(AHEAD) as usize;
            let data = files.part(&self.path, self.offset + at, size).ok()?;
            if data.len() != size {
                return None;
            }
            whole.update(&data[..(body.saturating_sub(at) as usize).min(size)]);
            sums.push(Sha256::digest(&data).into());
            at += size as u64;
        }
        self.sums = sums;
        (<[u8; 32]>::from(whole.finalize()) == *expected).then_some(())
    }

    fn segment(&self, page: u64) -> Option<Segment> {
        let found = self
            .segments
            .iter()
            .find(|s| page.checked_sub(s.address).is_some_and(|at| at < s.size));
        found.copied()
    }

    /// Los bytes del ejecutable desde `from`, sin pasar de `to.len()`.
    fn read(&mut self, files: &mut Files, from: u64, to: &mut [u8]) -> Option<()> {
        let mut done = 0;
        while done < to.len() {
            let at = from + done as u64;
            let inside = at.checked_sub(self.ahead.0).map(|i| i as usize);
            match inside.filter(|&i| i < self.ahead.1.len()) {
                Some(i) => {
                    let part = (self.ahead.1.len() - i).min(to.len() - done);
                    to[done..done + part].copy_from_slice(&self.ahead.1[i..i + part]);
                    done += part;
                }
                None => {
                    let start = at - at % AHEAD;
                    let size = self.length.checked_sub(start)?.min(AHEAD) as usize;
                    let data = files.part(&self.path, self.offset + start, size).ok()?;
                    if start + data.len() as u64 <= at {
                        return None;
                    }
                    // Cambiado en el disco desde que se comprobó la firma.
                    let sum = self.sums.get((start / AHEAD) as usize);
                    if sum.is_some_and(|s| *s != <[u8; 32]>::from(Sha256::digest(&data))) {
                        audit::record(Kind::Altered);
                        return None;
                    }
                    self.ahead = (start, data);
                }
            }
        }
        Some(())
    }

    /// Un marco para el proceso: libre o, sin memoria, el de la página de solo
    /// lectura más antigua.
    pub fn frame(&mut self, space: &mut dyn Space) -> Option<u64> {
        if let Some(frame) = space.fresh() {
            return Some(frame);
        }
        let (page, frame) = self.resident.pop_front()?;
        space.unmap(page);
        Some(frame)
    }

    /// Deja en `bytes` la memoria que el programa tiene desde `HEAP_BASE`.
    /// `false` si no cabe en la que queda.
    pub fn resize(&mut self, space: &mut dyn Space, bytes: u64) -> bool {
        if bytes > HEAP_END - HEAP_BASE {
            return false;
        }
        let size = bytes.next_multiple_of(PAGE);
        if size > self.heap {
            let untouched = size / PAGE - self.used.len() as u64;
            if untouched > space.available() / PAGE {
                return false;
            }
        } else {
            let gone = self.used.split_off(&(HEAP_BASE + size));
            for &page in gone.keys() {
                space.unmap(page);
            }
            space.release(&gone.into_values().collect());
        }
        self.heap = size;
        true
    }

    /// Atiende el primer acceso a `address`. `false` si no es del programa, ya
    /// estaba cargada (entonces el fallo es otro) o no se puede cargar.
    pub fn fault(&mut self, files: &mut Files, space: &mut dyn Space, address: u64) -> bool {
        let page = address - address % PAGE;
        if (HEAP_BASE..HEAP_BASE + self.heap).contains(&page) {
            if space.mapped(page) {
                return false;
            }
            let Some(frame) = self.frame(space) else {
                return false;
            };
            space.bytes(frame).fill(0);
            let done = space.map(page, frame, true, false);
            if done {
                self.used.insert(page, frame);
            }
            return done;
        }
        let Some(segment) = self.segment(page) else {
            return false;
        };
        if space.mapped(page) {
            return false;
        }
        let Some(frame) = self.frame(space) else {
            return false;
        };
        let into = page - segment.address;
        let stored = segment
            .file_size
            .min(segment.size)
            .saturating_sub(into)
            .min(PAGE) as usize;
        let bytes = space.bytes(frame);
        bytes.fill(0);
        if self
            .read(files, segment.file_offset + into, &mut bytes[..stored])
            .is_none()
            || !space.map(page, frame, segment.write, segment.execute)
        {
            return false;
        }
        if !segment.write {
            self.resident.push_back((page, frame));
        }
        true
    }

    /// Carga lo que falte de `length` bytes desde `address`: antes de que el
    /// kernel copie de o a ahí.
    pub fn touch(&mut self, files: &mut Files, space: &mut dyn Space, address: u64, length: u64) {
        let end = address.saturating_add(length);
        let heap = (HEAP_BASE, self.heap);
        for s in 0..=self.segments.len() {
            let (start, size) = self.segments.get(s).map_or(heap, |s| (s.address, s.size));
            let from = address.max(start);
            let to = end.min(start.saturating_add(size));
            let mut page = from - from % PAGE;
            while page < to {
                self.fault(files, space, page);
                page += PAGE;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::{collections::BTreeMap, vec};

    /// Un proceso con sitio para `limit` marcos.
    struct Small {
        limit: u64,
        used: u64,
        frames: BTreeMap<u64, Vec<u8>>,
        pages: BTreeMap<u64, u64>,
    }

    impl Space for Small {
        fn mapped(&mut self, page: u64) -> bool {
            self.pages.contains_key(&page)
        }
        fn fresh(&mut self) -> Option<u64> {
            (self.used < self.limit).then(|| {
                self.used += 1;
                let frame = self.frames.len() as u64 + 1;
                self.frames.insert(frame, vec![0; PAGE as usize]);
                frame
            })
        }
        fn unmap(&mut self, page: u64) {
            self.pages.remove(&page);
        }
        fn bytes(&mut self, frame: u64) -> &mut [u8] {
            self.frames.get_mut(&frame).unwrap()
        }
        fn available(&mut self) -> u64 {
            (self.limit - self.used) * PAGE
        }
        fn release(&mut self, frames: &BTreeSet<u64>) {
            self.used -= frames.len() as u64;
        }
        fn map(&mut self, page: u64, frame: u64, _: bool, _: bool) -> bool {
            self.pages.insert(page, frame).is_none()
        }
    }

    #[test]
    fn a_signed_program_changed_on_disk_is_not_loaded() {
        let data: Vec<u8> = (0..3 * AHEAD).map(|i| (i / PAGE) as u8).collect();
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(vec![Box::new(disk)]);
        files.save("/0/app", &data).unwrap();
        let mut program = Program {
            path: "/0/app".into(),
            offset: 0,
            length: data.len() as u64,
            entry: 0,
            segments: Vec::new(),
            ahead: (0, Vec::new()),
            sums: Vec::new(),
            resident: VecDeque::new(),
            heap: 0,
            used: BTreeMap::new(),
        };
        let digest: [u8; 32] = Sha256::digest(&data).into();
        let length = data.len() as u64;
        assert!(program.seal(&mut files, length, &[0; 32]).is_none());
        assert!(program.seal(&mut files, length, &digest).is_some());
        let mut byte = [0];
        assert!(program.read(&mut files, AHEAD, &mut byte).is_some());
        let mut changed = data.clone();
        changed[2 * AHEAD as usize] ^= 1;
        files.save("/0/app", &changed).unwrap();
        assert!(program.read(&mut files, 0, &mut byte).is_some());
        assert!(program.read(&mut files, 2 * AHEAD, &mut byte).is_none());
    }

    #[test]
    fn runs_a_program_bigger_than_its_memory() {
        let data: Vec<u8> = (0..200 * PAGE).map(|i| (i / PAGE) as u8).collect();
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(vec![Box::new(disk)]);
        files.save("/0/app", &data).unwrap();
        let segment = |address, size, file_offset, file_size, write| Segment {
            address,
            size,
            file_offset,
            file_size,
            write,
            execute: !write,
        };
        let mut program = Program {
            path: "/0/app".into(),
            offset: 0,
            length: data.len() as u64,
            entry: 0x1_0000,
            // 199 páginas de código y, detrás, una escrita y otra a ceros.
            segments: vec![
                segment(0x1_0000, 199 * PAGE, 0, 199 * PAGE, false),
                segment(0x100_0000, 2 * PAGE, 199 * PAGE, PAGE, true),
            ],
            ahead: (0, Vec::new()),
            sums: Vec::new(),
            resident: VecDeque::new(),
            heap: 0,
            used: BTreeMap::new(),
        };
        let mut space = Small {
            limit: 8,
            used: 0,
            frames: BTreeMap::new(),
            pages: BTreeMap::new(),
        };
        program.touch(&mut files, &mut space, 0x100_0000, 2 * PAGE);
        let written = space.pages[&0x100_0000];
        space.bytes(written)[0] = 42;
        // Dos vueltas por todo el código con ocho marcos.
        for round in 0..2 {
            for page in 0..199 {
                let address = 0x1_0000 + page * PAGE + 7;
                let at = address - address % PAGE;
                if !space.mapped(at) {
                    assert!(program.fault(&mut files, &mut space, address), "{round}");
                }
                let frame = space.pages[&at];
                assert_eq!(space.bytes(frame)[9], page as u8);
            }
        }
        assert_eq!(space.used, 8);
        // Lo escrito no se descarta.
        assert_eq!(space.bytes(written)[0], 42);
        let zeros = space.pages[&0x100_1000];
        assert!(space.bytes(zeros).iter().all(|&b| b == 0));
        assert!(!program.fault(&mut files, &mut space, 0x100_0000));
        assert!(!program.fault(&mut files, &mut space, 0x200_0000));

        // Memoria pedida: cabe lo que quede libre, llega a cero y se devuelve.
        assert!(!program.fault(&mut files, &mut space, HEAP_BASE));
        space.limit = 16;
        assert!(!program.resize(&mut space, 9 * PAGE));
        assert!(program.resize(&mut space, 8 * PAGE - 1));
        program.touch(&mut files, &mut space, HEAP_BASE, 8 * PAGE);
        assert_eq!(space.used, 16);
        let frame = space.pages[&(HEAP_BASE + 7 * PAGE)];
        assert!(space.bytes(frame).iter().all(|&b| b == 0));
        assert!(!program.fault(&mut files, &mut space, HEAP_BASE + 8 * PAGE));
        assert!(program.resize(&mut space, PAGE));
        assert_eq!(space.used, 9);
        assert!(!space.mapped(HEAP_BASE + PAGE) && space.mapped(HEAP_BASE));
    }
}
