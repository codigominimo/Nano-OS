//! Planificador por turnos y buzones de mensajes. No sabe de registros ni de
//! memoria: solo quién puede ejecutarse.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use nano_abi::MESSAGE_BYTES;

/// Mensajes que caben en un buzón.
pub const QUEUE: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Ready,
    /// Esperando un mensaje.
    Blocked,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Message {
    pub from: usize,
    pub length: usize,
    pub data: [u8; MESSAGE_BYTES],
}

#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    NoProcess,
    TooBig,
    Full,
}

struct Process {
    state: State,
    mailbox: VecDeque<Message>,
    ticks: u32,
}

/// Los identificadores empiezan en 1, en orden de creación.
#[derive(Default)]
pub struct Scheduler {
    processes: Vec<Process>,
    current: usize,
}

impl Scheduler {
    pub fn spawn(&mut self) -> usize {
        self.processes.push(Process {
            state: State::Ready,
            mailbox: VecDeque::with_capacity(QUEUE),
            ticks: 0,
        });
        self.processes.len()
    }

    fn get(&mut self, pid: usize) -> Option<&mut Process> {
        self.processes.get_mut(pid.checked_sub(1)?)
    }

    /// Vuelve a usar el hueco de un proceso terminado.
    pub fn reuse(&mut self, pid: usize) {
        if let Some(process) = self.get(pid)
            && process.state == State::Finished
        {
            process.state = State::Ready;
            process.ticks = 0;
        }
    }

    /// El proceso en ejecución; 0 si aún no se ha elegido ninguno.
    pub fn current(&self) -> usize {
        self.current
    }

    pub fn state(&self, pid: usize) -> Option<State> {
        Some(self.processes.get(pid.checked_sub(1)?)?.state)
    }

    /// Elige el siguiente preparado después del actual (que puede repetir).
    pub fn schedule(&mut self) -> Option<usize> {
        let count = self.processes.len();
        let next = (1..=count)
            .map(|step| (self.current + step - 1) % count + 1)
            .find(|&pid| self.processes[pid - 1].state == State::Ready)?;
        self.current = next;
        Some(next)
    }

    /// ¿Queda alguno preparado?
    pub fn any_ready(&self) -> bool {
        self.processes.iter().any(|p| p.state == State::Ready)
    }

    /// Lo deja esperando algo que no es un mensaje.
    pub fn block(&mut self, pid: usize) {
        if let Some(process) = self.get(pid) {
            process.state = State::Blocked;
        }
    }

    pub fn wake(&mut self, pid: usize) {
        if let Some(process) = self.get(pid)
            && process.state == State::Blocked
        {
            process.state = State::Ready;
        }
    }

    /// Devuelve el presupuesto de CPU: ha llegado trabajo nuevo.
    pub fn refill(&mut self, pid: usize) {
        if let Some(process) = self.get(pid) {
            process.ticks = 0;
        }
    }

    /// Cuenta un tick de CPU y dice cuántos lleva el proceso.
    pub fn tick(&mut self, pid: usize) -> u32 {
        self.get(pid).map_or(0, |p| {
            p.ticks = p.ticks.saturating_add(1);
            p.ticks
        })
    }

    pub fn finish(&mut self, pid: usize) {
        if let Some(process) = self.get(pid) {
            process.state = State::Finished;
            process.mailbox.clear();
        }
    }

    pub fn send(&mut self, from: usize, to: usize, bytes: &[u8]) -> Result<(), SendError> {
        if bytes.len() > MESSAGE_BYTES {
            return Err(SendError::TooBig);
        }
        let target = self
            .get(to)
            .filter(|p| p.state != State::Finished)
            .ok_or(SendError::NoProcess)?;
        if target.mailbox.len() >= QUEUE {
            return Err(SendError::Full);
        }
        let mut data = [0; MESSAGE_BYTES];
        data[..bytes.len()].copy_from_slice(bytes);
        target.mailbox.push_back(Message {
            from,
            length: bytes.len(),
            data,
        });
        target.state = State::Ready;
        Ok(())
    }

    /// Siguiente mensaje; sin ninguno, el proceso queda bloqueado.
    pub fn receive(&mut self, pid: usize) -> Option<Message> {
        let process = self.get(pid)?;
        let message = process.mailbox.pop_front();
        if message.is_none() {
            process.state = State::Blocked;
        }
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> Scheduler {
        let mut scheduler = Scheduler::default();
        for _ in 0..3 {
            scheduler.spawn();
        }
        scheduler
    }

    #[test]
    fn takes_turns_skipping_blocked_and_finished() {
        let mut s = three();
        assert_eq!(s.schedule(), Some(1));
        assert_eq!(s.schedule(), Some(2));
        assert_eq!(s.receive(2), None);
        assert_eq!(s.schedule(), Some(3));
        s.finish(3);
        assert_eq!(s.schedule(), Some(1));
        assert_eq!(s.schedule(), Some(1));
        s.finish(1);
        assert_eq!(s.schedule(), None);
        assert_eq!(s.state(2), Some(State::Blocked));
    }

    #[test]
    fn delivers_messages_in_order_and_wakes_the_receiver() {
        let mut s = three();
        assert_eq!(s.receive(2), None);
        s.send(1, 2, b"uno").unwrap();
        s.send(3, 2, b"dos").unwrap();
        assert_eq!(s.state(2), Some(State::Ready));
        let first = s.receive(2).unwrap();
        assert_eq!((first.from, &first.data[..first.length]), (1, &b"uno"[..]));
        assert_eq!(s.receive(2).unwrap().from, 3);
    }

    #[test]
    fn rejects_bad_sends() {
        let mut s = three();
        assert_eq!(s.send(1, 0, b""), Err(SendError::NoProcess));
        assert_eq!(s.send(1, 9, b""), Err(SendError::NoProcess));
        assert_eq!(
            s.send(1, 2, &[0; MESSAGE_BYTES + 1]),
            Err(SendError::TooBig)
        );
        for _ in 0..QUEUE {
            s.send(1, 2, b"x").unwrap();
        }
        assert_eq!(s.send(1, 2, b"x"), Err(SendError::Full));
        s.finish(2);
        assert_eq!(s.send(1, 2, b"x"), Err(SendError::NoProcess));
    }
}
