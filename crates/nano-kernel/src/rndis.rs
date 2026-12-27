//! Formato de RNDIS, el protocolo de red USB de Microsoft que usan los móviles
//! Android al compartir conexión. No confía en el dispositivo.

/// Cabecera de un paquete de datos.
pub const HEADER: usize = 44;
pub const INITIALIZE: u32 = 2;
pub const QUERY: u32 = 4;
pub const SET: u32 = 5;
/// Bit que distingue una respuesta.
const ANSWER: u32 = 0x8000_0000;
/// `OID_GEN_CURRENT_PACKET_FILTER` y `OID_802_3_CURRENT_ADDRESS`.
pub const PACKET_FILTER: u32 = 0x0001_010E;
pub const ADDRESS: u32 = 0x0101_0102;

fn put(buffer: &mut [u8], at: usize, value: u32) {
    buffer[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn get(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(at..)?.first_chunk()?))
}

/// Escribe el mensaje de control `kind` y devuelve su longitud. `body` son las
/// palabras que siguen al tipo, la longitud y el número de petición.
pub fn control(buffer: &mut [u8], kind: u32, request: u32, body: &[u32]) -> usize {
    let length = 12 + body.len() * 4;
    put(buffer, 0, kind);
    put(buffer, 4, length as u32);
    put(buffer, 8, request);
    for (index, &word) in body.iter().enumerate() {
        put(buffer, 12 + index * 4, word);
    }
    length
}

/// ¿Es `data` la respuesta correcta a esa petición?
pub fn succeeded(data: &[u8], kind: u32, request: u32) -> bool {
    // En la de arranque el estado va en el mismo sitio que en las demás.
    get(data, 0) == Some(kind | ANSWER) && get(data, 8) == Some(request) && get(data, 12) == Some(0)
}

/// Lo consultado, de la respuesta a un `QUERY`.
pub fn answer(data: &[u8]) -> Option<&[u8]> {
    let length = get(data, 16)? as usize;
    // El desplazamiento se cuenta desde el número de petición.
    let start = (get(data, 20)? as usize).checked_add(8)?;
    data.get(start..start.checked_add(length)?)
}

/// Cabecera de envío para una trama de `length` bytes.
pub fn header(buffer: &mut [u8], length: usize) {
    buffer[..HEADER].fill(0);
    put(buffer, 0, 1);
    put(buffer, 4, (HEADER + length) as u32);
    put(buffer, 8, HEADER as u32 - 8);
    put(buffer, 12, length as u32);
}

/// Primer paquete de `data`: dónde está su trama y cuánto ocupa el mensaje.
pub fn packet(data: &[u8]) -> Option<(usize, usize, usize)> {
    let total = get(data, 4)? as usize;
    let start = (get(data, 8)? as usize).checked_add(8)?;
    let length = get(data, 12)? as usize;
    let inside = start.checked_add(length)? <= total && total <= data.len();
    (get(data, 0) == Some(1) && inside && total >= HEADER).then_some((start, length, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_packets_round_trip() {
        let mut buffer = [0; 128];
        header(&mut buffer, 60);
        buffer[HEADER..HEADER + 60].fill(7);
        assert_eq!(packet(&buffer), Some((HEADER, 60, HEADER + 60)));
        // Cortado o con una longitud imposible.
        assert_eq!(packet(&buffer[..50]), None);
        put(&mut buffer, 12, u32::MAX);
        assert_eq!(packet(&buffer), None);
    }

    #[test]
    fn control_messages() {
        let mut buffer = [0; 64];
        assert_eq!(control(&mut buffer, QUERY, 3, &[ADDRESS, 0, 20, 0]), 28);
        let mut reply = [0; 30];
        put(&mut reply, 0, QUERY | ANSWER);
        put(&mut reply, 8, 3);
        put(&mut reply, 16, 6);
        put(&mut reply, 20, 16);
        reply[24..].fill(2);
        assert!(succeeded(&reply, QUERY, 3));
        assert!(!succeeded(&reply, SET, 3));
        assert_eq!(answer(&reply), Some(&[2; 6][..]));
        put(&mut reply, 16, 7);
        assert_eq!(answer(&reply), None);
    }
}
