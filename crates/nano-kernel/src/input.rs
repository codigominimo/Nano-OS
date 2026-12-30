//! Teclado y ratón (PS/2 y USB): bytes a eventos, y la cola que los guarda.

use alloc::collections::VecDeque;
use nano_abi::input::Event;

const CAPACITY: usize = 64;

/// Juego de códigos 1, distribución estadounidense; 0 es «sin signo».
const KEYS: &[u8; 58] =
    b"\0\x1B1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0\0\0 ";

/// Los signos que cambian con mayúsculas, sin ellas y con ellas.
const PLAIN: &[u8; 21] = b"1234567890-=[]\\;'`,./";
const SHIFTED: &[u8; 21] = b"!@#$%^&*()_+{}|:\"~<>?";

/// Distribución del teclado. La española salvo que se compile con
/// `NANO_KEYBOARD=es`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    Es,
    Us,
}

impl Default for Layout {
    fn default() -> Self {
        match option_env!("NANO_KEYBOARD") {
            Some("es") => Layout::Es,
            _ => Layout::Us,
        }
    }
}

/// Teclas de la distribución española, nombradas por el signo estadounidense de
/// su posición (`<` es la tecla de más de los teclados europeos): sola, con
/// Mayús y con AltGr. 0: el signo no es ASCII y no se escribe.
#[allow(clippy::byte_char_slices, reason = "en columnas se comprueba mejor")]
const SPANISH: &[[u8; 4]; 22] = &[
    [b'1', b'1', b'!', b'|'],
    [b'2', b'2', b'"', b'@'],
    [b'3', b'3', 0, b'#'],
    [b'4', b'4', b'$', b'~'],
    [b'5', b'5', b'%', 0],
    [b'6', b'6', b'&', 0],
    [b'7', b'7', b'/', 0],
    [b'8', b'8', b'(', 0],
    [b'9', b'9', b')', 0],
    [b'0', b'0', b'=', 0],
    [b'-', b'\'', b'?', 0],
    [b'=', 0, 0, 0],
    [b'[', b'`', b'^', b'['],
    [b']', b'+', b'*', b']'],
    [b';', 0, 0, 0],
    [b'\'', 0, 0, b'{'],
    [b'`', 0, 0, b'\\'],
    [b'\\', 0, 0, b'}'],
    [b',', b',', b';', 0],
    [b'.', b'.', b':', 0],
    [b'/', b'-', b'_', 0],
    [b'<', b'<', b'>', 0],
];

/// Mayús, Bloq Mayús (solo letras) y AltGr sobre la tecla `key`; 0 si esa
/// combinación no da ningún signo.
fn typed(layout: Layout, key: u8, shift: bool, caps: bool, altgr: bool) -> u8 {
    let altgr = altgr && layout == Layout::Es;
    if key.is_ascii_lowercase() {
        return match shift != caps {
            _ if altgr => 0,
            true => key.to_ascii_uppercase(),
            false => key,
        };
    }
    match layout {
        Layout::Es => match SPANISH.iter().find(|entry| entry[0] == key) {
            Some(entry) => entry[if altgr { 3 } else { 1 + usize::from(shift) }],
            None if altgr => 0,
            None => key,
        },
        Layout::Us => match PLAIN.iter().position(|&plain| plain == key) {
            Some(at) if shift => SHIFTED[at],
            _ => key,
        },
    }
}
/// Los controles que dan las teclas de edición, como en la consola de Linux.
pub mod key {
    pub const HOME: u8 = 1;
    pub const LEFT: u8 = nano_abi::input::key::LEFT;
    pub const INTERRUPT: u8 = 3;
    pub const DELETE: u8 = 4;
    pub const END: u8 = 5;
    pub const RIGHT: u8 = nano_abi::input::key::RIGHT;
    pub const REDRAW: u8 = 12;
    pub const DOWN: u8 = nano_abi::input::key::DOWN;
    pub const UP: u8 = nano_abi::input::key::UP;
    pub const ERASE: u8 = 21;
}

/// El control de una tecla de edición según su código: el de la secuencia `E0`
/// de PS/2 o el de evdev, que usa virtio.
fn editing(code: u8, extended: bool) -> Option<u8> {
    Some(match (code, extended) {
        (0x47, true) | (102, false) => key::HOME,
        (0x48, true) | (103, false) => key::UP,
        (0x4B, true) | (105, false) => key::LEFT,
        (0x4D, true) | (106, false) => key::RIGHT,
        (0x4F, true) | (107, false) => key::END,
        (0x50, true) | (108, false) => key::DOWN,
        (0x53, true) | (111, false) => key::DELETE,
        _ => return None,
    })
}

/// Con Ctrl pulsado, una letra da su control.
fn control(key: u8, ctrl: bool) -> u8 {
    match ctrl && key.is_ascii_alphabetic() {
        true => key & 0x1F,
        false => key,
    }
}

#[derive(Default)]
pub struct Decoder {
    extended: bool,
    /// Ctrl izquierdo (bit 0) y derecho (bit 1).
    ctrl: u8,
    /// Mayús izquierda (bit 0) y derecha (bit 1) pulsadas.
    shift: u8,
    caps: bool,
    altgr: bool,
    layout: Layout,
    packet: [u8; 3],
    received: usize,
}

impl Decoder {
    /// Solo pulsaciones (y soltar Mayús y Ctrl).
    pub fn keyboard(&mut self, code: u8) -> Option<Event> {
        if code == 0xE0 {
            self.extended = true;
            return None;
        }
        if core::mem::take(&mut self.extended) {
            // Alt derecha.
            match code {
                0x38 => self.altgr = true,
                0xB8 => self.altgr = false,
                0x1D => self.ctrl |= 2,
                0x9D => self.ctrl &= !2,
                _ => return editing(code, true).map(Event::Key),
            }
            return None;
        }
        if let Some(key) = editing(code, false) {
            return Some(Event::Key(key));
        }
        match code {
            0x1D => self.ctrl |= 1,
            0x9D => self.ctrl &= !1,
            // Ctrl derecho de evdev.
            97 => self.ctrl |= 2,
            0x2A => self.shift |= 1,
            0xAA => self.shift &= !1,
            0x36 => self.shift |= 2,
            0xB6 => self.shift &= !2,
            0x3A => self.caps = !self.caps,
            _ => {}
        }
        let key = match code {
            0x56 if self.layout == Layout::Es => b'<',
            _ => *KEYS.get(usize::from(code))?,
        };
        if key == 0 {
            return None;
        }
        let key = typed(self.layout, key, self.shift != 0, self.caps, self.altgr);
        (key != 0).then_some(Event::Key(control(key, self.ctrl != 0)))
    }

    /// Paquetes de tres bytes. El primero siempre tiene el bit 3.
    pub fn mouse(&mut self, byte: u8) -> Option<Event> {
        if self.received == 0 && byte & 0x08 == 0 {
            return None;
        }
        self.packet[self.received] = byte;
        self.received += 1;
        if self.received < 3 {
            return None;
        }
        self.received = 0;
        let [flags, x, y] = self.packet;
        if flags & 0xC0 != 0 {
            return None;
        }
        let signed = |value: u8, negative: u8| {
            i16::from(value) - if flags & negative != 0 { 256 } else { 0 }
        };
        Some(Event::Mouse {
            dx: signed(x, 0x10),
            // En pantalla, «y» crece hacia abajo.
            dy: -signed(y, 0x20),
            buttons: flags & 0x07,
        })
    }
}

/// Signos de los usos HID `0x04..=0x38`, distribución estadounidense.
const USAGES: &[u8; 53] = b"abcdefghijklmnopqrstuvwxyz1234567890\n\x1B\x08\t -=[]\\\0;'`,./";

/// Informes del protocolo de arranque HID.
#[derive(Default)]
pub struct Hid {
    /// Teclas del informe anterior: una tecla mantenida no se repite.
    held: [u8; 6],
    caps: bool,
    layout: Layout,
}

impl Hid {
    /// Informe de teclado: modificadores, reservado y seis usos.
    pub fn keyboard(&mut self, report: &[u8], mut event: impl FnMut(Event)) {
        let Some(keys) = report.get(2..8) else {
            return;
        };
        // Demasiadas teclas a la vez: el informe no dice cuáles.
        if keys.contains(&1) {
            return;
        }
        // Bits 1 y 5 de los modificadores: Mayús izquierda y derecha.
        let shift = report[0] & 0x22 != 0;
        // Bit 6: Alt derecha.
        let altgr = report[0] & 0x40 != 0;
        for &usage in keys.iter().filter(|u| !self.held.contains(u)) {
            if usage == 0x39 {
                self.caps = !self.caps;
            }
            let moves = match usage {
                0x4A => Some(key::HOME),
                0x4C => Some(key::DELETE),
                0x4D => Some(key::END),
                0x4F => Some(key::RIGHT),
                0x50 => Some(key::LEFT),
                0x51 => Some(key::DOWN),
                0x52 => Some(key::UP),
                _ => None,
            };
            if let Some(key) = moves {
                event(Event::Key(key));
                continue;
            }
            let key = match usage {
                // Las dos teclas que no tiene un teclado estadounidense.
                0x32 if self.layout == Layout::Es => Some(b'\\'),
                0x64 if self.layout == Layout::Es => Some(b'<'),
                _ => usage
                    .checked_sub(4)
                    .and_then(|i| USAGES.get(usize::from(i)).copied()),
            };
            if let Some(key) = key.filter(|&k| k != 0) {
                let key = typed(self.layout, key, shift, self.caps, altgr);
                if key != 0 {
                    // Bits 0 y 4: los dos Ctrl.
                    event(Event::Key(control(key, report[0] & 0x11 != 0)));
                }
            }
        }
        self.held.copy_from_slice(keys);
    }

    /// Informe de ratón: botones y desplazamientos, con «y» hacia abajo.
    pub fn mouse(report: &[u8]) -> Option<Event> {
        let &[buttons, dx, dy] = report.first_chunk()?;
        Some(Event::Mouse {
            dx: i16::from(dx as i8),
            dy: i16::from(dy as i8),
            buttons: buttons & 0x07,
        })
    }
}

/// Cola acotada. Los movimientos seguidos se suman, pero nunca sobre el evento
/// en que cambian los botones: la pulsación ocurre donde estaba el cursor.
pub struct Queue {
    /// Cada evento, y si admite que se le sume otro.
    events: VecDeque<(Event, bool)>,
    buttons: u8,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            events: VecDeque::with_capacity(CAPACITY),
            buttons: 0,
        }
    }
}

impl Queue {
    pub fn push(&mut self, event: Event) {
        let mut moving = false;
        // De la posición absoluta solo interesa la última.
        if let Event::Pointer { buttons, .. } = event {
            moving = buttons == self.buttons;
            self.buttons = buttons;
            if moving && let Some((last @ Event::Pointer { .. }, true)) = self.events.back_mut() {
                *last = event;
                return;
            }
        }
        if let Event::Mouse { dx, dy, buttons } = event {
            moving = buttons == self.buttons;
            self.buttons = buttons;
            if moving
                && let Some((
                    Event::Mouse {
                        dx: last_x,
                        dy: last_y,
                        ..
                    },
                    true,
                )) = self.events.back_mut()
            {
                *last_x = last_x.saturating_add(dx);
                *last_y = last_y.saturating_add(dy);
                return;
            }
        }
        if self.events.len() < CAPACITY {
            self.events.push_back((event, moving));
        }
    }

    pub fn pop(&mut self) -> Option<Event> {
        self.events.pop_front().map(|(event, _)| event)
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Quita las pulsaciones de Ctrl+C y dice si había alguna.
    pub fn take_interrupt(&mut self) -> bool {
        let before = self.events.len();
        self.events
            .retain(|&(event, _)| event != Event::Key(key::INTERRUPT));
        self.events.len() < before
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hid_reports_become_events_once() {
        let mut hid = Hid {
            layout: Layout::Us,
            ..Hid::default()
        };
        let mut keys = alloc::vec::Vec::new();
        for report in [
            [0, 0, 0x04, 0, 0, 0, 0, 0],
            [0, 0, 0x04, 0x28, 0, 0, 0, 0],
            [0, 0, 1, 1, 1, 1, 1, 1],
            [0; 8],
            [0, 0, 0x04, 0xE0, 0x32, 0, 0, 0],
        ] {
            hid.keyboard(&report, |e| keys.push(e));
        }
        let typed = (*b"a\na").map(Event::Key);
        assert_eq!(keys, typed);
        assert_eq!(
            Hid::mouse(&[1, 0xFF, 2, 0]),
            Some(Event::Mouse {
                dx: -1,
                dy: 2,
                buttons: 1
            })
        );
        assert_eq!(Hid::mouse(&[1]), None);
    }

    #[test]
    fn shift_and_caps_lock() {
        let mut d = Decoder {
            layout: Layout::Us,
            ..Decoder::default()
        };
        // Mayús+a, Mayús+2, soltar, Bloq Mayús, a, 2.
        let codes = [0x2A, 0x1E, 0x03, 0xAA, 0x3A, 0xBA, 0x1E, 0x03];
        let typed: alloc::vec::Vec<_> = codes.iter().filter_map(|&c| d.keyboard(c)).collect();
        assert_eq!(typed, (*b"A@A2").map(Event::Key));
        let mut hid = Hid {
            layout: Layout::Us,
            ..Hid::default()
        };
        let mut keys = alloc::vec::Vec::new();
        for (modifiers, usage) in [(0x02, 0x04), (0x20, 0x33), (0, 0x39), (0x02, 0x04)] {
            hid.keyboard(&[modifiers, 0, usage, 0, 0, 0, 0, 0], |e| keys.push(e));
        }
        assert_eq!(keys, (*b"A:a").map(Event::Key));
    }

    #[test]
    fn spanish_layout() {
        let mut d = Decoder {
            layout: Layout::Es,
            ..Decoder::default()
        };
        // -, Mayús+7, Mayús+., la tecla de más, AltGr+2, soltar y 2; la ñ.
        let codes = [
            0x35, 0x2A, 0x08, 0x34, 0xAA, 0x56, 0xE0, 0x38, 0x03, 0xE0, 0xB8, 0x03, 0x27,
        ];
        let typed: alloc::vec::Vec<_> = codes.iter().filter_map(|&c| d.keyboard(c)).collect();
        assert_eq!(typed, (*b"-/:<@2").map(Event::Key));
        let mut hid = Hid {
            layout: Layout::Es,
            ..Hid::default()
        };
        let mut keys = alloc::vec::Vec::new();
        for (modifiers, usage) in [
            (0, 0x38),
            (0x40, 0x2F),
            (0x02, 0x30),
            (0, 0x33),
            (0x40, 0x32),
        ] {
            hid.keyboard(&[modifiers, 0, usage, 0, 0, 0, 0, 0], |e| keys.push(e));
        }
        assert_eq!(keys, (*b"-[*}").map(Event::Key));
    }

    #[test]
    fn decodes_keys() {
        let mut d = Decoder {
            layout: Layout::Us,
            ..Decoder::default()
        };
        for (code, key) in [
            (0x23, b'h'),
            (0x39, b' '),
            (0x0E, 8),
            (0x01, 27),
            (0x34, b'.'),
        ] {
            assert_eq!(d.keyboard(code), Some(Event::Key(key)), "{code:#x}");
        }
        assert_eq!(d.keyboard(0x23 | 0x80), None, "soltar");
        assert_eq!(d.keyboard(0xE0), None);
        assert_eq!(d.keyboard(0x23), None, "tecla extendida");
        assert_eq!(d.keyboard(0x7F), None);
    }

    #[test]
    fn decodes_mouse_packets_and_resynchronizes() {
        let mut d = Decoder {
            layout: Layout::Us,
            ..Decoder::default()
        };
        assert_eq!(d.mouse(0), None, "no es un primer byte");
        assert_eq!(d.mouse(0x29), None);
        assert_eq!(d.mouse(5), None);
        let moved = Event::Mouse {
            dx: 5,
            dy: 2,
            buttons: 1,
        };
        assert_eq!(d.mouse(0xFE), Some(moved));
    }

    #[test]
    fn merges_moves_but_keeps_button_changes() {
        let mut q = Queue::default();
        let at = |dx, buttons| Event::Mouse { dx, dy: 0, buttons };
        let pushed = [
            at(1, 0),
            at(2, 0),
            at(0, 1),
            at(3, 1),
            at(4, 1),
            Event::Key(b'a'),
        ];
        for event in pushed {
            q.push(event);
        }
        assert_eq!(q.pop(), Some(at(3, 0)));
        assert_eq!(q.pop(), Some(at(0, 1)), "la pulsación queda donde fue");
        assert_eq!(q.pop(), Some(at(7, 1)));
        assert_eq!(q.pop(), Some(Event::Key(b'a')));
        assert!(q.is_empty());
        for _ in 0..CAPACITY + 9 {
            q.push(Event::Key(b'x'));
        }
        assert_eq!(core::iter::from_fn(|| q.pop()).count(), CAPACITY);
    }
}
