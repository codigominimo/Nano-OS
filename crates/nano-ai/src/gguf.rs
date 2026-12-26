//! Lector de GGUF (versiones 2 y 3) sobre los bytes del archivo, sin copiarlos.
//! El archivo no es de fiar: todo acceso se comprueba.

pub const F32: u32 = 0;
const STRING: u32 = 8;
const ARRAY: u32 = 9;

#[derive(Clone, Copy)]
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let out = self.data.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(*self.bytes(4)?.first_chunk()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(*self.bytes(8)?.first_chunk()?))
    }

    fn size(&mut self) -> Option<usize> {
        usize::try_from(self.u64()?).ok()
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let length = self.size()?;
        self.bytes(length)
    }

    /// Salta un valor. Los arrays anidados no se admiten.
    fn skip(&mut self, kind: u32) -> Option<()> {
        let fixed = |kind| match kind {
            0 | 1 | 7 => Some(1),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            _ => None,
        };
        match kind {
            STRING => {
                self.string()?;
            }
            ARRAY => {
                let element = self.u32()?;
                let count = self.size()?;
                if element == STRING {
                    for _ in 0..count {
                        self.string()?;
                    }
                } else {
                    self.bytes(count.checked_mul(fixed(element)?)?)?;
                }
            }
            _ => {
                self.bytes(fixed(kind)?)?;
            }
        }
        Some(())
    }
}

/// Matriz o vector de `f32`: `rows` filas de `columns`.
#[derive(Clone, Copy)]
pub struct Tensor<'a> {
    data: &'a [u8],
    pub columns: usize,
    pub rows: usize,
}

impl<'a> Tensor<'a> {
    pub fn row(&self, index: usize) -> impl Iterator<Item = f32> + use<'a> {
        let width = self.columns * 4;
        let row = &self.data[index * width..][..width];
        row.as_chunks::<4>()
            .0
            .iter()
            .map(|&b| f32::from_le_bytes(b))
    }
}

#[derive(Clone, Copy)]
pub struct Gguf<'a> {
    metadata: Reader<'a>,
    pairs: usize,
    infos: Reader<'a>,
    tensors: usize,
    data: &'a [u8],
}

impl<'a> Gguf<'a> {
    pub fn parse(file: &'a [u8]) -> Option<Self> {
        let mut r = Reader { data: file, at: 0 };
        if r.bytes(4)? != b"GGUF" || !(2..=3).contains(&r.u32()?) {
            return None;
        }
        let tensors = r.size()?;
        let pairs = r.size()?;
        let metadata = r;
        let mut alignment = 32;
        for _ in 0..pairs {
            let key = r.string()?;
            let kind = r.u32()?;
            if key == b"general.alignment" && kind == 4 {
                alignment = r.u32()? as usize;
            } else {
                r.skip(kind)?;
            }
        }
        let infos = r;
        for _ in 0..tensors {
            r.string()?;
            let dims = r.u32()? as usize;
            r.bytes(dims.checked_mul(8)?.checked_add(12)?)?;
        }
        let start = r.at.checked_next_multiple_of(alignment.max(1))?;
        Some(Self {
            metadata,
            pairs,
            infos,
            tensors,
            data: file.get(start..)?,
        })
    }

    /// Tipo y posición del valor de una clave.
    fn value(&self, wanted: &str) -> Option<(u32, Reader<'a>)> {
        let mut r = self.metadata;
        for _ in 0..self.pairs {
            let key = r.string()?;
            let kind = r.u32()?;
            if key == wanted.as_bytes() {
                return Some((kind, r));
            }
            r.skip(kind)?;
        }
        None
    }

    pub fn u32(&self, key: &str) -> Option<u32> {
        match self.value(key)? {
            (4 | 5, mut r) => r.u32(),
            _ => None,
        }
    }

    pub fn f32(&self, key: &str) -> Option<f32> {
        match self.value(key)? {
            (6, mut r) => r.u32().map(f32::from_bits),
            _ => None,
        }
    }

    pub fn string(&self, key: &str) -> Option<&'a [u8]> {
        match self.value(key)? {
            (STRING, mut r) => r.string(),
            _ => None,
        }
    }

    fn array(&self, key: &str, element: u32) -> Option<(usize, Reader<'a>)> {
        let (kind, mut r) = self.value(key)?;
        (kind == ARRAY && r.u32()? == element).then_some(())?;
        Some((r.size()?, r))
    }

    pub fn strings(&self, key: &str) -> Option<Strings<'a>> {
        let (count, reader) = self.array(key, STRING)?;
        Some(Strings { count, reader })
    }

    /// Array de `f32`, como bytes.
    pub fn floats(&self, key: &str) -> Option<&'a [u8]> {
        let (count, mut r) = self.array(key, 6)?;
        r.bytes(count.checked_mul(4)?)
    }

    pub fn tensor(&self, wanted: &str) -> Option<Tensor<'a>> {
        let mut r = self.infos;
        for _ in 0..self.tensors {
            let name = r.string()?;
            let dims = r.u32()?;
            let (mut columns, mut rows) = (1, 1);
            for d in 0..dims {
                match d {
                    0 => columns = r.size()?,
                    1 => rows = r.size()?,
                    _ => {
                        r.u64()?;
                    }
                }
            }
            let kind = r.u32()?;
            let offset = r.size()?;
            if name == wanted.as_bytes() {
                (kind == F32 && (1..=2).contains(&dims)).then_some(())?;
                let length = columns.checked_mul(rows)?.checked_mul(4)?;
                let data = self.data.get(offset..offset.checked_add(length)?)?;
                return Some(Tensor {
                    data,
                    columns,
                    rows,
                });
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
pub struct Strings<'a> {
    pub count: usize,
    reader: Reader<'a>,
}

impl<'a> Strings<'a> {
    pub fn iter(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let mut reader = self.reader;
        (0..self.count).map_while(move |_| reader.string())
    }
}
