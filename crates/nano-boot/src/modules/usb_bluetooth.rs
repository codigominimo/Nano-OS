//! Adaptador Bluetooth por USB: órdenes por el punto 0, eventos por
//! interrupción y datos por los puntos masivos.

use super::{
    CONFIGURE_ENDPOINT, Controller, NORMAL, Platform, Ring, TRANSFER_EVENT, page, set, set64,
};
use crate::serial::Serial;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use nano_kernel::bluetooth::{Action, Radio};
use nano_kernel::input::Hid;

/// Lo más que ocupa un evento o un paquete ACL de los que se piden.
const BUFFER: u32 = 1024;

struct Pipe {
    dci: u32,
    ring: Ring,
    buffer: u64,
}

pub struct Adapter {
    pub slot: u32,
    control: Ring,
    data: u64,
    events: Pipe,
    input: Pipe,
    output: Pipe,
    radio: Radio,
    hid: Hid,
    /// Paquetes recibidos: si son eventos, y su contenido.
    received: VecDeque<(bool, Vec<u8>)>,
}

impl Controller {
    fn ask(&mut self, slot: u32, pipe_dci: u32) {
        self.registers
            .write32(self.doorbells + u64::from(slot) * 4, pipe_dci);
    }

    /// Prepara un adaptador ya direccionado. `ends` son los puntos de eventos,
    /// entrada y salida: contexto, paquete y tipo.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bluetooth(
        &mut self,
        platform: &mut Platform,
        slot: u32,
        control: Ring,
        (input, data): (u64, u64),
        (slot_context, entries): (u64, u32),
        ends: [(u32, u32, u32); 3],
        configuration: u8,
    ) -> Result<(), &'static str> {
        let mut control = control;
        self.control(slot, &mut control, [0, 9, configuration, 0], 0, 0, 0)?;
        let size = self.context;
        let (mut flags, mut last) = (1, 1);
        let mut pipes = Vec::new();
        for (dci, packet, kind) in ends {
            let ring = Ring::new(platform)?;
            flags |= 1 << dci;
            last = last.max(dci);
            let context = input + u64::from(dci + 1) * size;
            set(context, if kind == 7 { 6 << 16 } else { 0 });
            set(context + 4, 3 << 1 | kind << 3 | packet << 16);
            set64(context + 8, ring.base | 1);
            set(context + 16, packet | packet << 16);
            pipes.push(Pipe {
                dci,
                ring,
                buffer: page(platform)?,
            });
        }
        set(input + 4, flags);
        set(slot_context, entries | last << 27);
        self.order(input, CONFIGURE_ENDPOINT << 10 | slot << 24)?;
        let (Some(output), Some(bulk), Some(events)) = (pipes.pop(), pipes.pop(), pipes.pop())
        else {
            return Err("incomplete Bluetooth adapter");
        };
        let mut adapter = Adapter {
            slot,
            control,
            data,
            events,
            input: bulk,
            output,
            radio: Radio::default(),
            hid: Hid::default(),
            received: VecDeque::new(),
        };
        for pipe in [&mut adapter.events, &mut adapter.input] {
            pipe.ring
                .push(pipe.buffer, BUFFER, NORMAL << 10 | 1 << 5 | 1 << 2);
        }
        let wanted = [adapter.events.dci, adapter.input.dci];
        for dci in wanted {
            self.ask(slot, dci);
        }
        let _ = writeln!(Serial, "NANO usb.bluetooth=ready");
        let index = self.radios.len();
        self.radios.push(adapter);
        for action in nano_kernel::bluetooth::start() {
            self.act(index, action);
        }
        Ok(())
    }

    /// Guarda lo recibido por un adaptador; se atiende en `serve_radios`.
    pub(super) fn radio_data(&mut self, slot: u32, dci: u32, residual: u32) -> bool {
        let Some(adapter) = self.radios.iter_mut().find(|a| a.slot == slot) else {
            return false;
        };
        let (event, pipe) = if dci == adapter.events.dci {
            (true, &mut adapter.events)
        } else if dci == adapter.input.dci {
            (false, &mut adapter.input)
        } else {
            return dci == adapter.output.dci;
        };
        let length = BUFFER.saturating_sub(residual) as usize;
        let packet = (0..length)
            // SAFETY: `length <= BUFFER`, dentro del marco propio.
            .map(|i| unsafe { read_volatile((pipe.buffer + i as u64) as *const u8) })
            .collect();
        if adapter.received.len() < 64 {
            adapter.received.push_back((event, packet));
        }
        pipe.ring
            .push(pipe.buffer, BUFFER, NORMAL << 10 | 1 << 5 | 1 << 2);
        self.ask(slot, dci);
        true
    }

    pub(super) fn serve_radios(&mut self) {
        for index in 0..self.radios.len() {
            while let Some((event, packet)) = self.radios[index].received.pop_front() {
                let radio = &mut self.radios[index].radio;
                let actions = if event {
                    radio.event(&packet)
                } else {
                    radio.data(&packet)
                };
                for action in actions {
                    self.act(index, action);
                }
            }
        }
    }

    fn act(&mut self, index: usize, action: Action) {
        let pending = &mut self.pending;
        let adapter = &mut self.radios[index];
        let slot = adapter.slot;
        let copy = |at: u64, bytes: &[u8]| {
            for (i, &byte) in bytes.iter().take(BUFFER as usize).enumerate() {
                // SAFETY: como mucho `BUFFER` bytes en un marco propio.
                unsafe { write_volatile((at + i as u64) as *mut u8, byte) };
            }
        };
        match action {
            Action::Command(bytes) => {
                let data = adapter.data;
                copy(data, &bytes);
                let mut ring = core::mem::replace(&mut adapter.control, Ring::empty());
                let length = bytes.len().min(BUFFER as usize) as u16;
                let _ = self.control(slot, &mut ring, [0x20, 0, 0, 0], 0, data, length);
                self.radios[index].control = ring;
            }
            Action::Data(bytes) => {
                let pipe = &mut adapter.output;
                copy(pipe.buffer, &bytes);
                let length = bytes.len().min(BUFFER as usize) as u32;
                pipe.ring.push(pipe.buffer, length, NORMAL << 10 | 1 << 5);
                let dci = pipe.dci;
                self.ask(slot, dci);
                // El siguiente reutiliza el búfer: hay que esperar a que salga.
                while let Ok(done) = self.wait(TRANSFER_EVENT) {
                    if done.slot == slot && done.dci == dci {
                        break;
                    }
                }
            }
            Action::Passkey(passkey) => {
                let _ = writeln!(
                    Serial,
                    "NANO bluetooth.passkey={passkey:06} (type it on the keyboard, then Enter)"
                );
            }
            Action::Keyboard(report) => adapter.hid.keyboard(&report, |e| pending.push_back(e)),
            Action::Mouse(report) => {
                if let Some(event) = Hid::mouse(&report) {
                    pending.push_back(event);
                }
            }
        }
    }
}
