//! `sort`, `uniq` y `diff`, como en Linux.

use alloc::{format, vec, vec::Vec};
use core::cmp::Ordering;

fn lines(data: &[u8]) -> Vec<&[u8]> {
    data.split_inclusive(|&b| b == b'\n').collect()
}

/// La línea sin su salto.
fn bare(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

/// Compara los números con que empiezan las líneas; sin número, cero. Dígito
/// a dígito: el kernel no usa coma flotante y así no hay límite de tamaño.
fn by_number(a: &[u8], b: &[u8]) -> Ordering {
    /// El signo, las cifras enteras sin ceros delante y los decimales sin
    /// ceros detrás.
    fn parts(line: &[u8]) -> (Ordering, &[u8], &[u8]) {
        let line = line.trim_ascii_start();
        let (minus, line) = match line.strip_prefix(b"-") {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let digits = |text: &[u8]| text.iter().take_while(|b| b.is_ascii_digit()).count();
        let (mut whole, rest) = line.split_at(digits(line));
        let mut part = rest
            .strip_prefix(b".")
            .map_or(&rest[..0], |rest| &rest[..digits(rest)]);
        while let Some(rest) = whole.strip_prefix(b"0") {
            whole = rest;
        }
        while let Some(rest) = part.strip_suffix(b"0") {
            part = rest;
        }
        let sign = match (whole.is_empty() && part.is_empty(), minus) {
            (true, _) => Ordering::Equal,
            (_, true) => Ordering::Less,
            _ => Ordering::Greater,
        };
        (sign, whole, part)
    }
    let (a, b) = (parts(a), parts(b));
    let size = (a.1.len(), a.1, a.2).cmp(&(b.1.len(), b.1, b.2));
    a.0.cmp(&b.0).then(match a.0 {
        Ordering::Less => size.reverse(),
        _ => size,
    })
}
/// `sort [-r] [-n] [-u] [-f]`.
pub(crate) fn sort(data: &[u8], has: impl Fn(char) -> bool, out: &mut Vec<u8>) {
    let key = |a: &[u8], b: &[u8]| -> Ordering {
        if has('n') {
            return by_number(a, b);
        }
        if has('f') {
            let upper = u8::to_ascii_uppercase;
            return a.iter().map(upper).cmp(b.iter().map(upper));
        }
        a.cmp(b)
    };
    let mut all: Vec<&[u8]> = lines(data).into_iter().map(bare).collect();
    // A igualdad de clave, por la línea entera.
    all.sort_by(|a, b| key(a, b).then_with(|| a.cmp(b)));
    if has('r') {
        all.reverse();
    }
    if has('u') {
        all.dedup_by(|a, b| key(a, b) == Ordering::Equal);
    }
    for line in all {
        out.extend_from_slice(line);
        out.push(b'\n');
    }
}

/// `uniq [-c] [-d] [-u] [-i]`: junta las líneas iguales seguidas.
pub(crate) fn uniq(data: &[u8], has: impl Fn(char) -> bool, out: &mut Vec<u8>) {
    let all: Vec<&[u8]> = lines(data).into_iter().map(bare).collect();
    let equal = |a: &&[u8], b: &&[u8]| match has('i') {
        true => a.eq_ignore_ascii_case(b),
        false => a == b,
    };
    for group in all.chunk_by(equal) {
        let many = group.len() > 1;
        if (has('d') && !many) || (has('u') && many) {
            continue;
        }
        if has('c') {
            out.extend_from_slice(format!("{:>7} ", group.len()).as_bytes());
        }
        out.extend_from_slice(group[0]);
        out.push(b'\n');
    }
}

/// Cuántas líneas en común hay entre `a` y cada principio de `b`; con
/// `back`, empezando por el final. Solo dos filas: no importa el tamaño.
fn common(a: &[&[u8]], b: &[&[u8]], back: bool) -> Vec<usize> {
    let at = |list: &[&[u8]], i: usize| match back {
        true => list.len() - 1 - i,
        false => i,
    };
    let mut row = vec![0; b.len() + 1];
    for i in 0..a.len() {
        let mut diagonal = 0;
        for j in 0..b.len() {
            let above = row[j + 1];
            row[j + 1] = match a[at(a, i)] == b[at(b, j)] {
                true => diagonal + 1,
                false => above.max(row[j]),
            };
            diagonal = above;
        }
    }
    row
}

/// Las parejas de líneas iguales de la subsecuencia más larga (Hirschberg).
fn pairs(a: &[&[u8]], b: &[&[u8]], skip: (usize, usize), found: &mut Vec<(usize, usize)>) {
    let start = a.iter().zip(b).take_while(|p| p.0 == p.1).count();
    found.extend((0..start).map(|i| (skip.0 + i, skip.1 + i)));
    let (a, b) = (&a[start..], &b[start..]);
    let skip = (skip.0 + start, skip.1 + start);
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|p| p.0 == p.1)
        .count();
    let (whole_a, whole_b) = (a.len(), b.len());
    let (a, b) = (&a[..whole_a - end], &b[..whole_b - end]);
    if a.len() == 1 {
        if let Some(j) = b.iter().position(|line| *line == a[0]) {
            found.push((skip.0, skip.1 + j));
        }
    } else if !a.is_empty() && !b.is_empty() {
        let half = a.len() / 2;
        let front = common(&a[..half], b, false);
        let back = common(&a[half..], b, true);
        let cut = (0..=b.len())
            .max_by_key(|&j| front[j] + back[b.len() - j])
            .unwrap_or_default();
        pairs(&a[..half], &b[..cut], skip, found);
        pairs(&a[half..], &b[cut..], (skip.0 + half, skip.1 + cut), found);
    }
    found.extend((0..end).map(|i| (skip.0 + a.len() + i, skip.1 + b.len() + i)));
}

/// Un cambio: las líneas `a.0..a.1` pasan a ser las `b.0..b.1`.
#[derive(Clone, Copy)]
struct Change {
    a: (usize, usize),
    b: (usize, usize),
}

fn changes(a: &[&[u8]], b: &[&[u8]]) -> Vec<Change> {
    let mut same = Vec::new();
    pairs(a, b, (0, 0), &mut same);
    same.push((a.len(), b.len()));
    let mut found = Vec::new();
    let (mut i, mut j) = (0, 0);
    for (x, y) in same {
        if x > i || y > j {
            found.push(Change {
                a: (i, x),
                b: (j, y),
            });
        }
        (i, j) = (x + 1, y + 1);
    }
    found
}

fn put(out: &mut Vec<u8>, mark: &str, line: &[u8]) {
    out.extend_from_slice(mark.as_bytes());
    out.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        out.extend_from_slice(b"\n\\ No newline at end of file\n");
    }
}

/// `diff`: el formato normal o, con `unified`, el de `-u`.
pub(crate) fn diff(names: (&str, &str), old: &[u8], new: &[u8], unified: bool, out: &mut Vec<u8>) {
    let (a, b) = (lines(old), lines(new));
    let found = changes(&a, &b);
    if !unified {
        let range = |(from, to): (usize, usize)| match to - from {
            0 => format!("{from}"),
            1 => format!("{to}"),
            _ => format!("{},{to}", from + 1),
        };
        for change in found {
            let kind = match (change.a.0 == change.a.1, change.b.0 == change.b.1) {
                (true, _) => 'a',
                (_, true) => 'd',
                _ => 'c',
            };
            let head = format!("{}{kind}{}\n", range(change.a), range(change.b));
            out.extend_from_slice(head.as_bytes());
            let (gone, come) = (&a[change.a.0..change.a.1], &b[change.b.0..change.b.1]);
            gone.iter().for_each(|line| put(out, "< ", line));
            if kind == 'c' {
                out.extend_from_slice(b"---\n");
            }
            come.iter().for_each(|line| put(out, "> ", line));
        }
        return;
    }
    const AROUND: usize = 3;
    if found.is_empty() {
        return;
    }
    out.extend_from_slice(format!("--- {}\n+++ {}\n", names.0, names.1).as_bytes());
    // Los cambios cercanos comparten trozo.
    for group in found.chunk_by(|x, y| y.a.0 - x.a.1 <= 2 * AROUND) {
        let (first, last) = (group[0], group[group.len() - 1]);
        let before = first.a.0.min(AROUND);
        let after = (a.len() - last.a.1).min(AROUND);
        let range = |from: usize, to: usize| match to - from {
            0 => format!("{from},0"),
            1 => format!("{to}"),
            n => format!("{},{n}", from + 1),
        };
        let head = format!(
            "@@ -{} +{} @@\n",
            range(first.a.0 - before, last.a.1 + after),
            range(first.b.0 - before, last.b.1 + after)
        );
        out.extend_from_slice(head.as_bytes());
        let mut at = first.a.0 - before;
        for change in group {
            a[at..change.a.0]
                .iter()
                .for_each(|line| put(out, " ", line));
            let (gone, come) = (&a[change.a.0..change.a.1], &b[change.b.0..change.b.1]);
            gone.iter().for_each(|line| put(out, "-", line));
            come.iter().for_each(|line| put(out, "+", line));
            at = change.a.1;
        }
        a[at..at + after]
            .iter()
            .for_each(|line| put(out, " ", line));
    }
}
