//! Lo que `core` no trae: exponencial, raíz, seno y coseno. Se calcula en `f64`
//! para que el error quede por debajo de la precisión de `f32`.

use core::f64::consts::{FRAC_PI_2, LN_2};

/// e^x, con el argumento acotado a lo que cabe en `f32`.
pub fn exp(x: f32) -> f32 {
    let x = f64::from(x).clamp(-87.0, 88.0);
    // x = k·ln2 + r, con |r| <= ln2/2.
    let k = (x / LN_2 + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let r = x - k as f64 * LN_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for n in 1..12 {
        term *= r / f64::from(n);
        sum += term;
    }
    (sum * f64::from_bits(((1023 + k) as u64) << 52)) as f32
}

pub fn sqrt(x: f32) -> f32 {
    if x.is_nan() || x <= 0.0 {
        return 0.0;
    }
    let x = f64::from(x);
    // Aproximación inicial a partir del exponente y Newton.
    let mut y = f64::from_bits((x.to_bits() >> 1) + (1023 << 51));
    for _ in 0..5 {
        y = 0.5 * (y + x / y);
    }
    y as f32
}

/// (seno, coseno) para ángulos no negativos.
pub fn sin_cos(angle: f32) -> (f32, f32) {
    let x = f64::from(angle);
    let quadrant = (x / FRAC_PI_2 + 0.5) as u64;
    let r = x - quadrant as f64 * FRAC_PI_2;
    let r2 = r * r;
    let (mut s, mut c, mut ts, mut tc) = (r, 1.0, r, 1.0);
    for n in 1..8 {
        let n = f64::from(n);
        ts *= -r2 / (2.0 * n * (2.0 * n + 1.0));
        tc *= -r2 / ((2.0 * n - 1.0) * 2.0 * n);
        s += ts;
        c += tc;
    }
    let (s, c) = (s as f32, c as f32);
    match quadrant % 4 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 2e-6 * b.abs().max(1.0)
    }

    #[test]
    fn matches_the_standard_library() {
        for i in -400..400 {
            let x = i as f32 * 0.21;
            assert!(close(exp(x), x.clamp(-87.0, 88.0).exp()), "exp {x}");
            let y = x.abs() * 7.0;
            assert!(close(sqrt(y), y.sqrt()), "sqrt {y}");
            let (s, c) = sin_cos(y);
            assert!(close(s, y.sin()) && close(c, y.cos()), "trig {y}");
        }
    }
}
