//! Inferencia de modelos Llama pequeños en GGUF `f32`, en la CPU. No reserva
//! memoria: el que llama presta [`Model::scratch_len`] valores.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

mod gguf;
mod math;

use core::fmt::Write;
use gguf::{Gguf, Strings, Tensor};

/// Acota el tamaño de [`Model`], que vive en la pila.
const MAX_LAYERS: usize = 8;
const MAX_HEAD: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Format,
    /// Arquitectura, tipo de tensor o tamaño que no se admite.
    Unsupported,
    Scratch,
}

#[derive(Clone, Copy)]
struct Layer<'a> {
    attention_norm: Tensor<'a>,
    query: Tensor<'a>,
    key: Tensor<'a>,
    value: Tensor<'a>,
    output: Tensor<'a>,
    feed_norm: Tensor<'a>,
    gate: Tensor<'a>,
    up: Tensor<'a>,
    down: Tensor<'a>,
}

#[derive(Clone, Copy)]
pub struct Model<'a> {
    embedding: Tensor<'a>,
    norm: Tensor<'a>,
    unembedding: Tensor<'a>,
    layers: [Option<Layer<'a>>; MAX_LAYERS],
    tokens: Strings<'a>,
    scores: &'a [u8],
    width: usize,
    feed: usize,
    heads: usize,
    key_heads: usize,
    rope: usize,
    base: f32,
    epsilon: f32,
    pub context: usize,
    bos: u32,
}

fn dot(row: impl Iterator<Item = f32>, x: &[f32]) -> f32 {
    row.zip(x).map(|(a, &b)| a * b).sum()
}

fn multiply(matrix: Tensor, x: &[f32], out: &mut [f32]) {
    for (index, out) in out.iter_mut().enumerate() {
        *out = dot(matrix.row(index), x);
    }
}

/// Normalización RMS de `x` sobre `out`.
fn normalize(x: &[f32], weight: Tensor, epsilon: f32, out: &mut [f32]) {
    let mean = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let scale = 1.0 / math::sqrt(mean + epsilon);
    for ((out, &v), w) in out.iter_mut().zip(x).zip(weight.row(0)) {
        *out = v * scale * w;
    }
}

fn softmax(x: &mut [f32]) {
    let top = x.iter().copied().fold(f32::MIN, f32::max);
    let mut sum = 0.0;
    for v in x.iter_mut() {
        *v = math::exp(*v - top);
        sum += *v;
    }
    x.iter_mut().for_each(|v| *v /= sum);
}

impl<'a> Model<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, Error> {
        let g = Gguf::parse(file).ok_or(Error::Format)?;
        if g.string("general.architecture") != Some(b"llama") {
            return Err(Error::Unsupported);
        }
        let number = |key| g.u32(key).map(|v| v as usize).ok_or(Error::Format);
        let width = number("llama.embedding_length")?;
        let feed = number("llama.feed_forward_length")?;
        let count = number("llama.block_count")?;
        let heads = number("llama.attention.head_count")?;
        let key_heads = number("llama.attention.head_count_kv")?;
        let context = number("llama.context_length")?;
        let rope = number("llama.rope.dimension_count")?;
        let fits = (1..=MAX_LAYERS).contains(&count)
            && (1..=4096).contains(&width)
            && (1..=16384).contains(&feed)
            && heads > 0
            && key_heads > 0
            && heads.is_multiple_of(key_heads)
            && width.is_multiple_of(heads);
        if !fits || width / heads > MAX_HEAD || rope > width / heads || !rope.is_multiple_of(2) {
            return Err(Error::Unsupported);
        }
        let shape = |name: &str, columns, rows| {
            g.tensor(name)
                .filter(|t| t.columns == columns && t.rows == rows)
                .ok_or(Error::Unsupported)
        };
        let tokens = g.strings("tokenizer.ggml.tokens").ok_or(Error::Format)?;
        let vocabulary = tokens.count;
        let scores = g.floats("tokenizer.ggml.scores").ok_or(Error::Format)?;
        if vocabulary == 0 || vocabulary > 1 << 18 || scores.len() != vocabulary * 4 {
            return Err(Error::Unsupported);
        }
        let embedding = shape("token_embd.weight", width, vocabulary)?;
        let key_width = width / heads * key_heads;
        let mut layers = [None; MAX_LAYERS];
        for (i, layer) in layers.iter_mut().take(count).enumerate() {
            let tensor = |part: &str, columns, rows| {
                let mut name = Name::default();
                write!(name, "blk.{i}.{part}.weight").map_err(|_| Error::Format)?;
                shape(name.as_str(), columns, rows)
            };
            *layer = Some(Layer {
                attention_norm: tensor("attn_norm", width, 1)?,
                query: tensor("attn_q", width, width)?,
                key: tensor("attn_k", width, key_width)?,
                value: tensor("attn_v", width, key_width)?,
                output: tensor("attn_output", width, width)?,
                feed_norm: tensor("ffn_norm", width, 1)?,
                gate: tensor("ffn_gate", width, feed)?,
                up: tensor("ffn_up", width, feed)?,
                down: tensor("ffn_down", feed, width)?,
            });
        }
        Ok(Self {
            embedding,
            norm: shape("output_norm.weight", width, 1)?,
            // Sin capa de salida propia, se reutiliza la de entrada.
            unembedding: shape("output.weight", width, vocabulary).unwrap_or(embedding),
            layers,
            tokens,
            scores,
            width,
            feed,
            heads,
            key_heads,
            rope,
            base: g.f32("llama.rope.freq_base").unwrap_or(10_000.0),
            epsilon: g
                .f32("llama.attention.layer_norm_rms_epsilon")
                .ok_or(Error::Format)?,
            context,
            bos: g.u32("tokenizer.ggml.bos_token_id").unwrap_or(1),
        })
    }

    fn layer_count(&self) -> usize {
        self.layers.iter().flatten().count()
    }

    fn key_width(&self) -> usize {
        self.width / self.heads * self.key_heads
    }

    /// Valores que necesita una ventana de `context` posiciones.
    pub fn scratch_len(&self, context: usize) -> usize {
        let cache = 2 * self.layer_count() * context * self.key_width();
        cache + 4 * self.width + 3 * self.feed + context + self.tokens.count
    }

    fn token(&self, id: u32) -> &'a [u8] {
        self.tokens.iter().nth(id as usize).unwrap_or_default()
    }

    fn find(&self, text: &[&[u8]]) -> Option<u32> {
        let length = text.iter().map(|t| t.len()).sum::<usize>();
        let matches = |token: &[u8]| {
            let mut rest = token;
            token.len() == length
                && text.iter().all(|part| {
                    let (head, tail) = rest.split_at(part.len());
                    rest = tail;
                    head == *part
                })
        };
        self.tokens.iter().position(matches).map(|i| i as u32)
    }

    fn score(&self, id: u32) -> f32 {
        let at = id as usize * 4;
        let bytes = self.scores.get(at..).and_then(|s| s.first_chunk());
        bytes.map_or(f32::MIN, |&b| f32::from_le_bytes(b))
    }

    /// Divide el texto en tokens (estilo SentencePiece): letras sueltas que se
    /// funden empezando por la pareja mejor puntuada. Devuelve cuántos.
    pub fn encode(&self, text: &str, out: &mut [u32]) -> Option<usize> {
        const SPACE: &[u8] = "\u{2581}".as_bytes();
        let mut count = 0;
        let mut push = |id| {
            *out.get_mut(count)? = id;
            count += 1;
            Some(())
        };
        push(self.bos)?;
        push(self.find(&[SPACE])?)?;
        for c in text.chars() {
            let mut bytes = [0; 4];
            let c = c.encode_utf8(&mut bytes).as_bytes();
            push(self.find(&[if c == b" " { SPACE } else { c }])?)?;
        }
        loop {
            let pairs = out[1..count].windows(2).enumerate();
            let best = pairs
                .filter_map(|(i, p)| {
                    let id = self.find(&[self.token(p[0]), self.token(p[1])])?;
                    Some((self.score(id), i + 1, id))
                })
                .max_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, at, id)) = best else {
                return Some(count);
            };
            out[at] = id;
            out.copy_within(at + 2..count, at + 1);
            count -= 1;
        }
    }

    /// Escribe los bytes de un token; el texto puede ir partido entre tokens.
    pub fn decode(&self, id: u32, out: &mut impl FnMut(u8)) {
        let token = self.token(id);
        // Un byte suelto se guarda como `<0x0A>`.
        if let [b'<', b'0', b'x', high, low, b'>'] = token {
            let digit = |c: &u8| char::from(*c).to_digit(16);
            if let (Some(h), Some(l)) = (digit(high), digit(low)) {
                return out((h * 16 + l) as u8);
            }
        }
        let mut rest = token;
        while let Some((&byte, tail)) = rest.split_first() {
            if let Some(after) = rest.strip_prefix("\u{2581}".as_bytes()) {
                out(b' ');
                rest = after;
            } else {
                out(byte);
                rest = tail;
            }
        }
    }

    /// Token que sigue a `token` en la posición `position` (el más probable).
    /// Las posiciones deben llegar en orden desde 0 con el mismo `scratch`.
    pub fn step(
        &self,
        token: u32,
        position: usize,
        context: usize,
        scratch: &mut [f32],
    ) -> Result<u32, Error> {
        let context = context.min(self.context);
        let vocabulary = self.tokens.count;
        if scratch.len() < self.scratch_len(context)
            || position >= context
            || token as usize >= vocabulary
        {
            return Err(Error::Scratch);
        }
        let (width, key_width) = (self.width, self.key_width());
        let head = width / self.heads;
        let cache = context * key_width;
        let (caches, rest) = scratch.split_at_mut(2 * self.layer_count() * cache);
        let (x, rest) = rest.split_at_mut(width);
        let (normal, rest) = rest.split_at_mut(width);
        let (query, rest) = rest.split_at_mut(width);
        let (mixed, rest) = rest.split_at_mut(width);
        let (gate, rest) = rest.split_at_mut(self.feed);
        let (up, rest) = rest.split_at_mut(self.feed);
        let (_, rest) = rest.split_at_mut(self.feed);
        let (weights, rest) = rest.split_at_mut(context);
        let logits = &mut rest[..vocabulary];

        for (x, v) in x.iter_mut().zip(self.embedding.row(token as usize)) {
            *x = v;
        }
        let log_base = ln(self.base);
        // Gira cada pareja de cada cabeza según la posición.
        let rotate = |values: &mut [f32]| {
            for head_values in values.chunks_mut(head) {
                let pairs = head_values[..self.rope].as_chunks_mut::<2>().0;
                for (i, pair) in pairs.iter_mut().enumerate() {
                    let frequency = math::exp(-((2 * i) as f32) / self.rope as f32 * log_base);
                    let (sin, cos) = math::sin_cos(position as f32 * frequency);
                    let [a, b] = *pair;
                    *pair = [a * cos - b * sin, a * sin + b * cos];
                }
            }
        };

        for (l, layer) in self.layers.iter().flatten().enumerate() {
            normalize(x, layer.attention_norm, self.epsilon, normal);
            multiply(layer.query, normal, query);
            rotate(query);
            let (keys, values) = caches[2 * l * cache..][..2 * cache].split_at_mut(cache);
            let at = position * key_width;
            multiply(layer.key, normal, &mut keys[at..at + key_width]);
            multiply(layer.value, normal, &mut values[at..at + key_width]);
            rotate(&mut keys[at..at + key_width]);

            for h in 0..self.heads {
                let q = &query[h * head..][..head];
                let shared = h / (self.heads / self.key_heads) * head;
                let weights = &mut weights[..=position];
                for (t, w) in weights.iter_mut().enumerate() {
                    let k = &keys[t * key_width + shared..][..head];
                    *w = dot(k.iter().copied(), q) / math::sqrt(head as f32);
                }
                softmax(weights);
                let out = &mut mixed[h * head..][..head];
                out.fill(0.0);
                for (t, &w) in weights.iter().enumerate() {
                    let v = &values[t * key_width + shared..][..head];
                    out.iter_mut().zip(v).for_each(|(o, &v)| *o += w * v);
                }
            }
            for (i, x) in x.iter_mut().enumerate() {
                *x += dot(layer.output.row(i), mixed);
            }

            normalize(x, layer.feed_norm, self.epsilon, normal);
            multiply(layer.gate, normal, gate);
            multiply(layer.up, normal, up);
            // SwiGLU.
            for (g, &u) in gate.iter_mut().zip(up.iter()) {
                *g = *g / (1.0 + math::exp(-*g)) * u;
            }
            for (i, x) in x.iter_mut().enumerate() {
                *x += dot(layer.down.row(i), gate);
            }
        }
        normalize(x, self.norm, self.epsilon, normal);
        multiply(self.unembedding, normal, logits);
        let best = logits.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1));
        Ok(best.map_or(0, |(i, _)| i as u32))
    }
}

/// Logaritmo natural de un número mayor que 1, por bisección sobre `exp`.
fn ln(x: f32) -> f32 {
    let (mut low, mut high) = (0.0_f32, 88.0);
    for _ in 0..32 {
        let middle = (low + high) / 2.0;
        if math::exp(middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

struct Name {
    text: [u8; 48],
    length: usize,
}

impl Default for Name {
    fn default() -> Self {
        Self {
            text: [0; 48],
            length: 0,
        }
    }
}

impl Name {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.length]).unwrap_or_default()
    }
}

impl Write for Name {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.length + s.len();
        let out = self
            .text
            .get_mut(self.length..end)
            .ok_or(core::fmt::Error)?;
        out.copy_from_slice(s.as_bytes());
        self.length = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
