//! Reloj de la placa (CMOS): interpreta sus registros. La hora es la que tenga
//! puesta el equipo, UTC o local según lo haya dejado otro sistema.

#[derive(Debug, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Bit del registro B: valores en binario y no en BCD.
const BINARY: u8 = 0x04;
/// Bit del registro B: horas de 0 a 23.
const HOURS_24: u8 = 0x02;

/// `raw` son segundos, minutos, horas, día, mes, año y siglo (0 si no hay).
pub fn decode(raw: [u8; 7], status: u8) -> Option<DateTime> {
    let number = |value: u8| {
        if status & BINARY != 0 {
            Some(value)
        } else {
            (value & 0x0F < 10 && value >> 4 < 10).then(|| (value >> 4) * 10 + (value & 0x0F))
        }
    };
    let [second, minute, hour, day, month, year, century] = raw;
    // En formato de 12 horas, el bit alto indica la tarde.
    let hour = if status & HOURS_24 != 0 {
        number(hour)?
    } else {
        let afternoon = hour & 0x80 != 0;
        number(hour & 0x7F)? % 12 + if afternoon { 12 } else { 0 }
    };
    let century = match century {
        0 => 20,
        value => number(value)?,
    };
    let time = DateTime {
        year: u16::from(century) * 100 + u16::from(number(year)?),
        month: number(month)?,
        day: number(day)?,
        hour,
        minute: number(minute)?,
        second: number(second)?,
    };
    let valid = (1..=12).contains(&time.month)
        && (1..=31).contains(&time.day)
        && time.hour < 24
        && time.minute < 60
        && time.second < 60;
    valid.then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcd_and_binary() {
        let time = DateTime {
            year: 2030,
            month: 12,
            day: 31,
            hour: 23,
            minute: 59,
            second: 58,
        };
        let bcd = [0x58, 0x59, 0x23, 0x31, 0x12, 0x30, 0x20];
        assert_eq!(decode(bcd, HOURS_24), Some(time));
        let binary = [58, 59, 23, 31, 12, 30, 0];
        assert_eq!(
            decode(binary, HOURS_24 | BINARY).map(|t| t.year),
            Some(2030)
        );
    }

    #[test]
    fn twelve_hours() {
        let at = |hour| decode([0, 0, hour, 1, 1, 0, 0], 0).map(|t| t.hour);
        assert_eq!(at(0x12), Some(0));
        assert_eq!(at(0x92), Some(12));
        assert_eq!(at(0x81), Some(13));
    }

    #[test]
    fn rejects_nonsense() {
        assert_eq!(decode([0xFF; 7], HOURS_24), None);
        assert_eq!(decode([0, 0, 0, 1, 13, 0, 0], HOURS_24 | BINARY), None);
    }
}
