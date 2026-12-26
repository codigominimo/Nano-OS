//! Copia un árbol de dispositivos añadiendo reservas de memoria. Lo usa el
//! cargador UEFI, que no tiene reservador: por eso escribe en un búfer dado.

fn be32(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?) as usize)
}

fn put(out: &mut [u8], at: &mut usize, bytes: &[u8]) -> Option<()> {
    let end = at.checked_add(bytes.len())?;
    out.get_mut(*at..end)?.copy_from_slice(bytes);
    *at = end;
    Some(())
}

/// Devuelve cuántos bytes de `out` ocupa la copia; `extra` son tramos
/// `[inicio, fin)`. `None` si el árbol está dañado o no cabe.
pub fn with_reservations(blob: &[u8], extra: &[(u64, u64)], out: &mut [u8]) -> Option<usize> {
    if be32(blob, 0)? != 0xD00D_FEED {
        return None;
    }
    let block = |offset: usize, size: usize| {
        let from = be32(blob, offset)?;
        blob.get(from..from.checked_add(be32(blob, size)?)?)
    };
    let (structure, strings) = (block(8, 36)?, block(12, 32)?);
    let mut at = 40;
    let mut old = be32(blob, 16)?;
    loop {
        let entry: &[u8; 16] = blob.get(old..)?.first_chunk()?;
        if *entry == [0; 16] {
            break;
        }
        put(out, &mut at, entry)?;
        old += 16;
    }
    for &(start, end) in extra {
        put(out, &mut at, &start.to_be_bytes())?;
        put(out, &mut at, &end.checked_sub(start)?.to_be_bytes())?;
    }
    put(out, &mut at, &[0; 16])?;
    let structure_at = at;
    put(out, &mut at, structure)?;
    let strings_at = at;
    put(out, &mut at, strings)?;
    let header = [
        0xD00D_FEED,
        at,
        structure_at,
        strings_at,
        40,
        17,
        16,
        be32(blob, 28)?,
        strings.len(),
        structure.len(),
    ];
    let mut to = 0;
    for value in header {
        put(out, &mut to, &u32::try_from(value).ok()?.to_be_bytes())?;
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_reservations_and_rejects_damage() {
        // Cabecera, una reserva, estructura de 4 bytes y nombres de 2.
        let mut blob = [0u8; 78];
        for (index, value) in [0xD00D_FEED_u32, 78, 72, 76, 40, 17, 16, 0, 2, 4]
            .iter()
            .enumerate()
        {
            blob[index * 4..][..4].copy_from_slice(&value.to_be_bytes());
        }
        blob[47] = 1;
        blob[55] = 2;
        blob[72..].copy_from_slice(b"abcdef");
        let mut out = [0xFF; 128];
        let length = with_reservations(&blob, &[(0x1000, 0x3000)], &mut out).unwrap();
        assert_eq!(length, 94);
        assert_eq!(
            &out[56..72],
            [0x1000_u64.to_be_bytes(), 0x2000_u64.to_be_bytes()].concat()
        );
        assert_eq!(&out[88..length], b"abcdef");
        assert_eq!(with_reservations(&blob, &[], &mut out[..40]), None);
        for at in 0..blob.len() {
            let mut bad = blob;
            bad[at] ^= 0xFF;
            let _ = with_reservations(&bad, &[(0, 1)], &mut out);
        }
    }
}
