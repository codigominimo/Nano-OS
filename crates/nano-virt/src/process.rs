//! Programas en modo usuario en ARM64 y RISC-V. El kernel entra en uno con
//! `Context::run`, que vuelve en cada llamada, interrupción o fallo; no hay
//! interrupciones dentro del kernel. Las llamadas son las de `nano_abi`.

use crate::arch::{self, Context};
use crate::{Physical, Serial, TICKS, Trap, println, screen};
use alloc::boxed::Box;
use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::Ordering;
use nano_abi::input::pack;
use nano_abi::{
    DISPLAY_BASE, HEAP_BASE, MESSAGE_BYTES, OUTPUT_BYTES, REQUEST_BYTES, RESPONSE_BYTES,
    STACK_ROOM, USER_BASE, USER_END, call, error,
};
use nano_kernel::app::{self, Exit, Input, Job};
use nano_kernel::elf;
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::net::{PORT, Service};
use nano_kernel::pager::{Program, Space};
use nano_kernel::paging39::{self, Kind, Tables};
use nano_kernel::process::{Scheduler, SendError, State};
use nano_kernel::shell::{self, Command, Output, Shell};
use nano_kernel::{files::Files, install::Disk};

const STACK_PAGES: u64 = 8;
const LOG_BYTES: u64 = 128;
/// Ticks de CPU que puede gastar un programa sin recibir trabajo.
const TICK_BUDGET: u32 = 100;

/// Tablas de un proceso: sus marcos se anotan para devolverlos.
struct Owned<'a, 'b> {
    frames: &'a mut FrameAllocator<'b>,
    owned: &'a mut Vec<u64>,
}

impl Owned<'_, '_> {
    fn frame(&mut self) -> Option<u64> {
        let frame = self.frames.alloc()?;
        // SAFETY: marco recién reservado y mapeado en identidad.
        unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
        self.owned.push(frame);
        Some(frame)
    }
}

impl Tables for Owned<'_, '_> {
    fn read(&mut self, table: u64, index: usize) -> u64 {
        Physical {
            frames: &mut *self.frames,
            count: 0,
        }
        .read(table, index)
    }

    fn write(&mut self, table: u64, index: usize, entry: u64) {
        Physical {
            frames: &mut *self.frames,
            count: 0,
        }
        .write(table, index, entry);
    }

    fn alloc(&mut self) -> Option<u64> {
        self.frame()
    }
}

struct Process {
    name: String,
    root: u64,
    frames: Vec<u64>,
    context: Box<Context>,
    /// El programa que se carga según se usa: solo las aplicaciones de disco.
    pager: Option<Program>,
}

/// Las páginas de una aplicación, para el paginador.
struct UserSpace<'a, 'b> {
    memory: Owned<'a, 'b>,
    root: u64,
    spare: u64,
}

impl Space for UserSpace<'_, '_> {
    fn mapped(&mut self, page: u64) -> bool {
        paging39::lookup_user(&mut self.memory, arch::PAGING, self.root, page).is_some()
    }

    fn fresh(&mut self) -> Option<u64> {
        if self.memory.frames.free_bytes() <= self.spare {
            return None;
        }
        self.memory.frame()
    }

    fn unmap(&mut self, page: u64) {
        // La TLB se invalida al volver a la raíz del proceso.
        paging39::unmap_user(&mut self.memory, arch::PAGING, self.root, page);
    }

    fn available(&mut self) -> u64 {
        self.memory.frames.free_bytes().saturating_sub(self.spare)
    }

    fn release(&mut self, frames: &BTreeSet<u64>) {
        self.memory.owned.retain(|f| !frames.contains(f));
        for &frame in frames {
            let _ = self.memory.frames.free(frame);
        }
    }

    fn bytes(&mut self, frame: u64) -> &mut [u8] {
        // SAFETY: marco del proceso, mapeado en identidad y sin más usos.
        unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE_SIZE as usize) }
    }

    fn map(&mut self, page: u64, frame: u64, write: bool, execute: bool) -> bool {
        let kind = match (write, execute) {
            (true, _) => Kind::Data,
            (false, true) => Kind::Code,
            (false, false) => Kind::ReadOnly,
        };
        if execute {
            arch::sync_code(frame, PAGE_SIZE);
        }
        paging39::map_user(&mut self.memory, arch::PAGING, self.root, page, frame, kind).is_ok()
    }
}

/// El espacio de una aplicación: lo del kernel y la pila; lo demás se carga al
/// usarlo.
fn empty_space(
    frames: &mut FrameAllocator,
    owned: &mut Vec<u64>,
    kernel_root: u64,
) -> Result<u64, &'static str> {
    let mut memory = Owned { frames, owned };
    let root = memory.frame().ok_or("out of memory")?;
    for index in 0..512 {
        let entry = memory.read(kernel_root, index);
        memory.write(root, index, entry);
    }
    for page in 1..=STACK_PAGES {
        let frame = memory.frame().ok_or("out of memory")?;
        let address = USER_END - page * PAGE_SIZE;
        paging39::map_user(&mut memory, arch::PAGING, root, address, frame, Kind::Data)
            .map_err(|_| "could not map")?;
    }
    Ok(root)
}

/// Espacio de direcciones con la imagen y la pila.
fn load(
    frames: &mut FrameAllocator,
    owned: &mut Vec<u64>,
    kernel_root: u64,
    pid: u64,
    file: &[u8],
) -> Result<(u64, Box<Context>), &'static str> {
    let image = elf::executable(file, arch::ELF_MACHINE).ok_or("not a program for this machine")?;
    let mut memory = Owned { frames, owned };
    let root = memory.frame().ok_or("out of memory")?;
    // Lo del kernel se comparte; el usuario va en una entrada libre.
    for index in 0..512 {
        let entry = memory.read(kernel_root, index);
        memory.write(root, index, entry);
    }
    let map = |memory: &mut Owned, address: u64, kind: Kind| {
        let frame = memory.frame().ok_or("out of memory")?;
        paging39::map_user(memory, arch::PAGING, root, address, frame, kind)
            .map_err(|_| "could not map")?;
        Ok::<u64, &'static str>(frame)
    };

    for segment in image.segments() {
        let start = segment.address.checked_sub(USER_BASE);
        let end = start.and_then(|s| s.checked_add(segment.size));
        if !segment.address.is_multiple_of(PAGE_SIZE)
            || end.is_none_or(|end| end > app::MAX_IMAGE)
            || (segment.write && segment.execute)
        {
            return Err("invalid segment");
        }
        let kind = match (segment.write, segment.execute) {
            (true, _) => Kind::Data,
            (false, true) => Kind::Code,
            (false, false) => Kind::ReadOnly,
        };
        let data = image.content(segment).ok_or("segment outside the file")?;
        for offset in (0..segment.size).step_by(PAGE_SIZE as usize) {
            let frame = map(&mut memory, segment.address + offset, kind)?;
            let chunk = data.get(offset as usize..).unwrap_or_default();
            let chunk = &chunk[..chunk.len().min(PAGE_SIZE as usize)];
            // SAFETY: el marco es propio y el trozo no pasa de una página.
            unsafe {
                core::ptr::copy_nonoverlapping(chunk.as_ptr(), frame as *mut u8, chunk.len());
            }
            if segment.execute {
                arch::sync_code(frame, PAGE_SIZE);
            }
        }
    }
    // La página bajo la pila queda sin mapear.
    for page in 1..=STACK_PAGES {
        map(&mut memory, USER_END - page * PAGE_SIZE, Kind::Data)?;
    }
    if !(USER_BASE..USER_BASE + app::MAX_IMAGE).contains(&image.entry) {
        return Err("invalid entry point");
    }
    Ok((
        root,
        Box::new(Context::new(image.entry, USER_END - 16, pid)),
    ))
}

/// Copia entre el kernel y el proceso comprobando cada página. Nunca usa la
/// dirección del usuario.
fn user_copy(
    frames: &mut FrameAllocator,
    root: u64,
    address: u64,
    buffer: &mut [u8],
    write: bool,
) -> bool {
    let Some(end) = address.checked_add(buffer.len() as u64) else {
        return false;
    };
    if address < USER_BASE || end > USER_END {
        return false;
    }
    let mut tables = Physical { frames, count: 0 };
    let mut done = 0;
    while done < buffer.len() {
        let at = address + done as u64;
        let Some((physical, writable)) = paging39::lookup_user(&mut tables, arch::PAGING, root, at)
        else {
            return false;
        };
        if write && !writable {
            return false;
        }
        let length = (buffer.len() - done).min((PAGE_SIZE - at % PAGE_SIZE) as usize);
        let user = physical as *mut u8;
        let kernel = buffer[done..done + length].as_mut_ptr();
        // SAFETY: el marco es del proceso y está mapeado en identidad.
        unsafe {
            if write {
                core::ptr::copy_nonoverlapping(kernel, user, length);
            } else {
                core::ptr::copy_nonoverlapping(user, kernel, length);
            }
        }
        done += length;
    }
    true
}

/// Lo que hay que hacer con el proceso tras atender su llamada.
enum Next {
    Return(u64),
    /// Que repita la llamada cuando despierte.
    Wait,
    Yield(u64),
    End,
}

struct Runtime<'a, 'b> {
    frames: &'a mut FrameAllocator<'b>,
    /// Memoria que las pilas no pueden tocar.
    spare: u64,
    processes: Vec<Process>,
    scheduler: Scheduler,
    net: Option<Service>,
    /// El proceso que atiende la red.
    listener: Option<usize>,
    /// El proceso que tiene la pantalla.
    viewer: Option<usize>,
    khz: u64,
    /// Los discos, para las órdenes de archivos.
    files: Files,
    kernel_root: u64,
    /// La aplicación en primer plano y el hueco de proceso que usan.
    job: Option<Job>,
    slot: Option<usize>,
}

impl Runtime<'_, '_> {
    fn poll(&mut self) {
        if let Some(net) = &mut self.net {
            net.poll(arch::counter() / self.khz / 10);
            if net.request().is_some()
                && let Some(pid) = self.listener
            {
                self.scheduler.wake(pid);
            }
        }
        let viewer = self.viewer.filter(|&pid| self.alive(pid));
        screen::poll(self.khz * 1000, viewer.is_some());
        if let Some(pid) = viewer
            && screen::has_events()
        {
            self.scheduler.wake(pid);
        }
    }

    fn alive(&self, pid: usize) -> bool {
        self.scheduler.state(pid) != Some(State::Finished)
    }

    /// Mapea la pantalla en el proceso, que pasa a ser su dueño.
    fn open_display(&mut self, pid: usize) -> Option<screen::Display> {
        let display = screen::display()?;
        if self.viewer == Some(pid) {
            return Some(display);
        }
        if self.viewer.is_some_and(|other| self.alive(other)) {
            return None;
        }
        let bytes = u64::from(display.stride) * u64::from(display.height) * 4;
        let process = &mut self.processes[pid - 1];
        let mut memory = Owned {
            frames: &mut *self.frames,
            owned: &mut process.frames,
        };
        for offset in (0..bytes).step_by(PAGE_SIZE as usize) {
            paging39::map_user(
                &mut memory,
                arch::PAGING,
                process.root,
                DISPLAY_BASE + offset,
                display.base + offset,
                Kind::Data,
            )
            .ok()?;
        }
        screen::unmirror();
        self.viewer = Some(pid);
        println!(
            "NANO display={}x{} pid={pid}",
            display.width, display.height
        );
        Some(display)
    }

    fn call(&mut self, pid: usize, number: u64, [first, second, third]: [u64; 3]) -> Next {
        let root = self.processes[pid - 1].root;
        let application = self.job.as_ref().is_some_and(|job| job.pid == pid);
        if application && !app::allowed(number) {
            return Next::Return(error::DENIED);
        }
        if application {
            self.prepare(pid, number, [first, second, third]);
        }
        let frames = &mut *self.frames;
        let result = match number {
            // Las aplicaciones solo tienen pantalla en x86-64, de momento.
            call::DISPLAY_OPEN | call::INPUT_WAIT if application => error::NO_DISPLAY,
            call::VERSION => nano_abi::VERSION,
            call::MEMORY if application => {
                match self.paged(pid, |pager, _, space| pager.resize(space, first)) {
                    Some(true) => HEAP_BASE,
                    _ => error::FULL,
                }
            }
            call::WRITE if application => {
                let mut text = [0; app::WRITE_BYTES];
                let text = &mut text[..second.min(app::WRITE_BYTES as u64) as usize];
                if !user_copy(frames, root, first, text, false) {
                    error::BAD_ADDRESS
                } else {
                    if let Some(job) = &mut self.job {
                        job.write(text, &mut Serial, OUTPUT_BYTES);
                    }
                    text.len() as u64
                }
            }
            call::ARGS if application => {
                let args = self.job.as_ref().map_or(&[][..], |job| &job.args);
                let mut args = args[..args.len().min(second as usize)].to_vec();
                if user_copy(frames, root, first, &mut args, true) {
                    args.len() as u64
                } else {
                    error::BAD_ADDRESS
                }
            }
            call::READ_LINE if application => {
                let job = self.job.as_mut().filter(|job| job.caller.is_none());
                let mut line = alloc::vec![0; second.min(nano_abi::LINE_BYTES as u64) as usize];
                // Se valida el búfer antes de quedarse la línea.
                if !user_copy(frames, root, first, &mut line, false)
                    || !user_copy(frames, root, first, &mut line, true)
                {
                    error::BAD_ADDRESS
                } else if let Some(job) = job {
                    match job.input.ready.take() {
                        Some(Some(typed)) => {
                            let length = typed.len().min(line.len());
                            line[..length].copy_from_slice(&typed[..length]);
                            user_copy(frames, root, first, &mut line[..length], true);
                            self.scheduler.refill(pid);
                            length as u64
                        }
                        Some(None) => error::NO_INPUT,
                        None => {
                            job.input.waiting = true;
                            self.scheduler.block(pid);
                            return Next::Wait;
                        }
                    }
                } else {
                    error::NO_INPUT
                }
            }
            call::STAT | call::LIST if application => {
                let listing = number == call::LIST;
                let length = second & u64::from(u32::MAX);
                let mut path = [0; nano_abi::PATH_BYTES];
                if !self.job.as_ref().is_some_and(|job| job.reads_files) {
                    error::DENIED
                } else if length > path.len() as u64 {
                    error::TOO_BIG
                } else if !user_copy(frames, root, first, &mut path[..length as usize], false) {
                    error::BAD_ADDRESS
                } else {
                    let path = &path[..length as usize];
                    let answer = if listing {
                        app::list(&mut self.files, path, (second >> 32) as usize)
                    } else {
                        app::stat(&mut self.files, path).map(|a| a.to_vec())
                    };
                    match answer {
                        Ok(mut bytes) => {
                            if !user_copy(self.frames, root, third, &mut bytes, true) {
                                error::BAD_ADDRESS
                            } else {
                                // Cada consulta lee del disco: no cuenta como bucle.
                                self.scheduler.refill(pid);
                                if listing { bytes.len() as u64 } else { 0 }
                            }
                        }
                        Err(code) => code,
                    }
                }
            }
            call::READ_FILE..=call::MKDIR if application => {
                let mut path = [0; nano_abi::PATH_BYTES];
                let mut request = [0; 24];
                let length = second.min(path.len() as u64 + 1) as usize;
                if length > path.len() {
                    error::TOO_BIG
                } else if !user_copy(frames, root, first, &mut path[..length], false)
                    || !user_copy(frames, root, third, &mut request, false)
                {
                    error::BAD_ADDRESS
                } else if let Some(job) = self.job.as_mut() {
                    let path = &path[..length];
                    let frames = &mut *self.frames;
                    let copy =
                        |at, data: &mut Vec<u8>, write| user_copy(frames, root, at, data, write);
                    let result = app::transfer(&mut self.files, job, number, path, &request, copy);
                    // Lee o escribe el disco: no cuenta como bucle.
                    self.scheduler.refill(pid);
                    result
                } else {
                    error::DENIED
                }
            }
            call::EXIT => {
                let name = &self.processes[pid - 1].name;
                println!("NANO process.exit pid={pid} name={name} code={first}");
                self.ended(pid, Exit::Code(first));
                return Next::End;
            }
            call::LOG => {
                let mut text = [0; LOG_BYTES as usize];
                let text = &mut text[..second.min(LOG_BYTES) as usize];
                if !user_copy(frames, root, first, text, false) {
                    error::BAD_ADDRESS
                } else {
                    // Sin caracteres de control: no puede fingir líneas del kernel.
                    let name = &self.processes[pid - 1].name;
                    let _ = write!(Serial, "NANO process.log pid={pid} name={name} ");
                    for &byte in text.iter() {
                        let shown = (0x20..0x7F).contains(&byte);
                        let _ = Serial.write_char(if shown { char::from(byte) } else { '?' });
                    }
                    let _ = Serial.write_char('\n');
                    0
                }
            }
            call::YIELD => return Next::Yield(0),
            call::SEND => {
                let mut data = [0; MESSAGE_BYTES];
                if third > MESSAGE_BYTES as u64 {
                    error::TOO_BIG
                } else if third != 0
                    && !user_copy(frames, root, second, &mut data[..third as usize], false)
                {
                    error::BAD_ADDRESS
                } else {
                    let to = usize::try_from(first).unwrap_or(0);
                    match self.scheduler.send(pid, to, &data[..third as usize]) {
                        Ok(()) => 0,
                        Err(SendError::NoProcess) => error::NO_PROCESS,
                        Err(SendError::TooBig) => error::TOO_BIG,
                        Err(SendError::Full) => error::FULL,
                    }
                }
            }
            call::RECEIVE => {
                // Se valida antes de sacar el mensaje, para no perderlo.
                let mut current = [0; MESSAGE_BYTES];
                if !user_copy(frames, root, first, &mut current, false)
                    || !user_copy(frames, root, first, &mut current, true)
                {
                    error::BAD_ADDRESS
                } else if let Some(mut message) = self.scheduler.receive(pid) {
                    let data = &mut message.data[..message.length];
                    user_copy(frames, root, first, data, true);
                    ((message.from as u64) << 32) | message.length as u64
                } else {
                    return Next::Wait;
                }
            }
            call::NET_RECEIVE => {
                if self.net.is_none() || self.listener.is_some_and(|owner| owner != pid) {
                    error::NO_NETWORK
                } else {
                    let mut buffer = [0; REQUEST_BYTES];
                    let buffer = &mut buffer[..second.min(REQUEST_BYTES as u64) as usize];
                    if !user_copy(frames, root, first, buffer, false)
                        || !user_copy(frames, root, first, buffer, true)
                    {
                        error::BAD_ADDRESS
                    } else {
                        // Pedir la red es declarar que se atiende el puerto.
                        if let Some(net) = &mut self.net {
                            net.listen();
                        }
                        if self.listener.replace(pid).is_none() {
                            println!("NANO net.listening port={PORT} pid={pid}");
                        }
                        if let Some(request) = self.net.as_mut().and_then(Service::take) {
                            let length = request.len().min(buffer.len());
                            buffer[..length].copy_from_slice(&request[..length]);
                            user_copy(frames, root, first, &mut buffer[..length], true);
                            self.scheduler.refill(pid);
                            length as u64
                        } else {
                            self.scheduler.block(pid);
                            return Next::Wait;
                        }
                    }
                }
            }
            call::NET_REPLY => {
                let mut response = [0; RESPONSE_BYTES];
                match &mut self.net {
                    Some(net) if self.listener == Some(pid) => {
                        if second > RESPONSE_BYTES as u64 {
                            error::TOO_BIG
                        } else if !user_copy(
                            frames,
                            root,
                            first,
                            &mut response[..second as usize],
                            false,
                        ) {
                            error::BAD_ADDRESS
                        } else if net.reply(&response[..second as usize]) {
                            0
                        } else {
                            error::NOT_CONNECTED
                        }
                    }
                    _ => error::NO_NETWORK,
                }
            }
            call::DISPLAY_OPEN => {
                let mut info = [0; 16];
                // Se valida el búfer antes de quedarse la pantalla.
                if !user_copy(frames, root, first, &mut info, false)
                    || !user_copy(frames, root, first, &mut info, true)
                {
                    error::BAD_ADDRESS
                } else if let Some(d) = self.open_display(pid) {
                    // Siempre azul, verde, rojo.
                    let values = [d.width, d.height, d.stride, 1];
                    for (out, value) in info.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                        *out = value.to_le_bytes();
                    }
                    user_copy(self.frames, root, first, &mut info, true);
                    DISPLAY_BASE
                } else {
                    error::NO_DISPLAY
                }
            }
            call::INPUT_WAIT => {
                if self.viewer != Some(pid) {
                    error::NO_DISPLAY
                } else {
                    self.poll();
                    if let Some(event) = screen::event() {
                        self.scheduler.refill(pid);
                        pack(event)
                    } else {
                        self.scheduler.block(pid);
                        return Next::Wait;
                    }
                }
            }
            call::COMMAND => {
                let mut line = alloc::vec![0; nano_abi::LINE_BYTES];
                let length = second.min(line.len() as u64) as usize;
                let mut answer = [0; OUTPUT_BYTES];
                if self.viewer != Some(pid) {
                    error::NO_DISPLAY
                } else if !user_copy(frames, root, first, &mut line[..length], false)
                    || !user_copy(frames, root, third, &mut answer, false)
                    || !user_copy(frames, root, third, &mut answer, true)
                {
                    error::BAD_ADDRESS
                } else {
                    answer = [0; OUTPUT_BYTES];
                    let mut out = Output {
                        buffer: &mut answer,
                        length: 0,
                    };
                    // Al repetirse la llamada, la aplicación sigue o ya acabó.
                    let waiting = self.job.as_ref().filter(|job| job.caller == Some(pid));
                    if let Some(job) = waiting {
                        if job.status.is_none() {
                            self.scheduler.block(pid);
                            return Next::Wait;
                        }
                        let job = self.reap();
                        if let Some(job) = job {
                            let _ = out.write_str(core::str::from_utf8(&job.output).unwrap_or("?"));
                            job.report(&mut out);
                        }
                    } else {
                        match shell::parse(&line[..length], &mut out) {
                            Some(Command::Run(run)) => {
                                if self.start(run.bytes(), Some(pid), &mut out) {
                                    self.scheduler.block(pid);
                                    return Next::Wait;
                                }
                            }
                            Some(command) => self.execute(command, &mut out),
                            None => {}
                        }
                    }
                    let written = out.length;
                    user_copy(self.frames, root, third, &mut answer[..written], true);
                    written as u64
                }
            }
            call::MODEL_OPEN => error::NO_MODEL,
            _ => error::NO_SUCH_CALL,
        };
        Next::Return(result)
    }

    fn step(&mut self, pid: usize, kernel_root: u64) {
        let process = &mut self.processes[pid - 1];
        arch::set_root(process.root);
        let trap = process.context.run();
        arch::set_root(kernel_root);
        match trap {
            Trap::Call { number, arguments } => match self.call(pid, number, arguments) {
                Next::Return(value) | Next::Yield(value) => {
                    self.processes[pid - 1].context.set_result(value);
                }
                Next::Wait => self.processes[pid - 1].context.retry(),
                Next::End => self.scheduler.finish(pid),
            },
            Trap::Timer => {
                self.poll();
                // Lo lanzado desde la consola no tiene tope: se para con Ctrl+C.
                let console = self
                    .job
                    .as_ref()
                    .is_some_and(|job| job.caller.is_none() && job.pid == pid);
                if self.scheduler.tick(pid) > TICK_BUDGET && !console {
                    self.kill(pid, format_args!("reason=budget"));
                }
            }
            Trap::Fault { address, .. }
                if self.page_in(pid, address) || self.grow_stack(pid, address) => {}
            Trap::Fault { address, cause } => {
                self.kill(pid, format_args!("cause={cause:#x} address={address:#x}"))
            }
        }
    }

    /// Hace algo con el paginador de `pid`, si es una aplicación de disco.
    fn paged<R>(
        &mut self,
        pid: usize,
        action: impl FnOnce(&mut Program, &mut Files, &mut UserSpace) -> R,
    ) -> Option<R> {
        let process = &mut self.processes[pid - 1];
        let pager = process.pager.as_mut()?;
        let mut space = UserSpace {
            memory: Owned {
                frames: &mut *self.frames,
                owned: &mut process.frames,
            },
            root: process.root,
            spare: self.spare,
        };
        Some(action(pager, &mut self.files, &mut space))
    }

    /// Carga la página del programa que se ha tocado por primera vez.
    fn page_in(&mut self, pid: usize, address: u64) -> bool {
        let done = self.paged(pid, |pager, files, space| {
            pager.fault(files, space, address)
        });
        // Se lee del disco: no cuenta como bucle.
        // La memoria a ceros no: sería un bucle sin fin.
        if done == Some(true) && address < HEAP_BASE {
            self.scheduler.refill(pid);
        }
        done == Some(true)
    }

    /// Carga lo que la llamada de una aplicación va a copiar.
    fn prepare(&mut self, pid: usize, number: u64, arguments: [u64; 3]) {
        let root = self.processes[pid - 1].root;
        self.paged(pid, |pager, files, space| {
            for (address, length) in app::buffers(number, arguments) {
                pager.touch(files, space, address, length);
            }
            let mut request = [0; 24];
            if (call::READ_FILE..=call::MKDIR).contains(&number)
                && !matches!(number, call::STAT | call::LIST)
                && user_copy(space.memory.frames, root, arguments[2], &mut request, false)
            {
                let (address, length) = app::data(&request);
                pager.touch(files, space, address, length);
            }
        });
    }

    /// Amplía la pila de `pid` hasta `address`, mientras quede memoria para el
    /// resto. La instrucción que falló se repite.
    fn grow_stack(&mut self, pid: usize, address: u64) -> bool {
        if !(USER_END - STACK_ROOM..USER_END).contains(&address) {
            return false;
        }
        let page = address - address % PAGE_SIZE;
        // Una aplicación puede ceder sus páginas de solo lectura.
        let paged = self.paged(pid, |pager, _, space| {
            if space.mapped(page) {
                return false;
            }
            let Some(frame) = pager.frame(space) else {
                return false;
            };
            space.bytes(frame).fill(0);
            space.map(page, frame, true, false)
        });
        if let Some(done) = paged {
            return done;
        }
        let process = &mut self.processes[pid - 1];
        let mut memory = Owned {
            frames: &mut *self.frames,
            owned: &mut process.frames,
        };
        if memory.frames.free_bytes() <= self.spare
            || paging39::lookup_user(&mut memory, arch::PAGING, process.root, page).is_some()
        {
            return false;
        }
        memory.frame().is_some_and(|frame| {
            paging39::map_user(
                &mut memory,
                arch::PAGING,
                process.root,
                page,
                frame,
                Kind::Data,
            )
            .is_ok()
        })
    }

    fn kill(&mut self, pid: usize, reason: core::fmt::Arguments) {
        let name = &self.processes[pid - 1].name;
        println!("NANO process.killed pid={pid} name={name} {reason}");
        self.scheduler.finish(pid);
        self.ended(pid, Exit::Killed);
    }

    /// Recoge lo tecleado para la aplicación de consola: Ctrl+C la para.
    fn keyboard(&mut self, pending: &mut VecDeque<u8>) {
        let running = |job: &&mut Job| job.caller.is_none() && job.status.is_none();
        let Some(job) = self.job.as_mut().filter(running) else {
            return;
        };
        let pid = job.pid;
        while let Some(byte) = pending.pop_front().or_else(screen::key) {
            if job.input.receive(byte) {
                println!("^C");
                self.scheduler.finish(pid);
                self.ended(pid, Exit::Killed);
                return;
            }
        }
        if job.input.line(&mut Serial) {
            self.scheduler.wake(pid);
        }
    }

    /// Anota el final de la aplicación y despierta a quien la esperaba.
    fn ended(&mut self, pid: usize, status: Exit) {
        if let Some(job) = self.job.as_mut().filter(|job| job.pid == pid) {
            job.status = Some(status);
            if let Some(caller) = job.caller {
                self.scheduler.wake(caller);
            }
        }
    }

    /// Recoge la aplicación terminada y devuelve su memoria.
    fn reap(&mut self) -> Option<Job> {
        let job = self.job.take()?;
        for frame in core::mem::take(&mut self.processes[job.pid - 1].frames) {
            let _ = self.frames.free(frame);
        }
        Some(job)
    }

    /// Carga desde un disco la aplicación de `line` y la deja lista.
    fn start(&mut self, line: &[u8], caller: Option<usize>, out: &mut dyn Write) -> bool {
        if self.job.is_some() {
            let _ = writeln!(out, "busy");
            return false;
        }
        let Some(launch) = app::fetch(&mut self.files, line, arch::ELF_MACHINE, out) else {
            return false;
        };
        let (name, program) = (launch.name, launch.program);
        let pid = self.slot.unwrap_or(self.processes.len() + 1);
        let mut owned = Vec::new();
        let root = match empty_space(self.frames, &mut owned, self.kernel_root) {
            Ok(root) => root,
            Err(reason) => {
                for frame in owned {
                    let _ = self.frames.free(frame);
                }
                let _ = writeln!(out, "{name}: {reason}");
                return false;
            }
        };
        let source = program.path.clone();
        let process = Process {
            name: name.clone(),
            root,
            frames: owned,
            context: Box::new(Context::new(program.entry, USER_END - 16, pid as u64)),
            pager: Some(program),
        };
        if self.slot.replace(pid).is_some() {
            self.processes[pid - 1] = process;
            self.scheduler.reuse(pid);
        } else {
            self.processes.push(process);
            self.scheduler.spawn();
        }
        println!("NANO process.spawn pid={pid} name={name}");
        self.job = Some(Job {
            pid,
            name,
            args: launch.args,
            caller,
            output: Vec::new(),
            status: None,
            reads_files: launch.reads_files,
            writes_files: launch.writes_files,
            display: launch.display,
            program: source,
            input: Input::default(),
        });
        true
    }

    /// ¿Hay una aplicación de la consola sin recoger?
    fn foreground(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.caller.is_none())
    }

    fn execute(&mut self, command: Command, out: &mut impl Write) {
        match command {
            Command::Memory => {
                let free = self.frames.free_bytes() / 1024;
                let _ = writeln!(out, "NANO mem.free_kib={free}");
            }
            Command::Network(line) => {
                let net = self.net.as_mut();
                let files = &mut self.files;
                // Aquí Ctrl+C todavía no las corta.
                nano_kernel::network_command(net, files, line.bytes(), &mut || false, out);
            }
            Command::Service(_) | Command::Setup => {
                self.files.status = 1;
                let _ = writeln!(out, "not available on this platform");
            }
            Command::Services => {
                for pid in 1..=self.processes.len() {
                    if self.scheduler.state(pid) != Some(State::Finished) {
                        let _ = writeln!(out, "  {pid} {}", self.processes[pid - 1].name);
                    }
                }
            }
            Command::Reboot => {
                crate::devices::shutdown();
                arch::reboot()
            }
            Command::Poweroff | Command::Exit => {}
            Command::Remove(line) => {
                let admin = nano_kernel::is_admin(&mut self.files);
                crate::devices::remove(line.bytes(), admin, out);
            }
            Command::File(line) => self.files.run(line.bytes(), out),
            Command::Run(line) => {
                if !self.start(line.bytes(), None, &mut Adapter(out)) {
                    self.files.status = 127;
                }
            }
        }
    }
}

/// `start` escribe en un `dyn Write`.
struct Adapter<'a, W: Write>(&'a mut W);

impl<W: Write> Write for Adapter<'_, W> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.0.write_str(text)
    }
}

/// Ejecuta `programs` y atiende la consola hasta que se pida terminar.
pub fn run(
    frames: &mut FrameAllocator,
    kernel_root: u64,
    programs: &[(String, Vec<u8>)],
    net: Option<Service>,
    frequency: u64,
    disks: Vec<Box<dyn Disk>>,
) {
    let spare = frames.free_bytes() / 16;
    let mut runtime = Runtime {
        spare,
        frames,
        processes: Vec::new(),
        scheduler: Scheduler::default(),
        net,
        listener: None,
        viewer: None,
        khz: (frequency / 1000).max(1),
        files: Files::new(disks),
        kernel_root,
        job: None,
        slot: None,
    };
    for (name, image) in programs {
        let pid = runtime.processes.len() + 1;
        let mut owned = Vec::new();
        match load(runtime.frames, &mut owned, kernel_root, pid as u64, image) {
            Ok((root, context)) => {
                runtime.scheduler.spawn();
                runtime.processes.push(Process {
                    name: name.clone(),
                    root,
                    frames: owned,
                    context,
                    pager: None,
                });
                println!("NANO process.spawn pid={pid} name={name}");
            }
            Err(reason) => {
                for frame in owned {
                    let _ = runtime.frames.free(frame);
                }
                println!("NANO process.rejected name={name} {reason}");
            }
        }
    }

    // El temporizador reparte el procesador y despierta las esperas.
    arch::timer_start(frequency / crate::HZ);
    let mut shell = Shell::default();
    let mut shown = false;
    let mut seen = TICKS.load(Ordering::Relaxed);
    // Teclas que una aplicación dejó sin leer.
    let mut pending = VecDeque::new();
    let mut looked = seen;
    loop {
        // Cada tic, también mientras la aplicación calcula.
        let now = TICKS.load(Ordering::Relaxed);
        let waiting = runtime.job.as_ref().is_some_and(|job| job.input.waiting);
        if now != looked || waiting {
            looked = now;
            runtime.keyboard(&mut pending);
        }
        if let Some(pid) = runtime.scheduler.schedule() {
            runtime.step(pid, kernel_root);
            continue;
        }
        runtime.poll();
        let open = runtime.viewer.is_none_or(|pid| !runtime.alive(pid));
        if open && !shown {
            shown = true;
            // El programa que tenía la pantalla ha terminado: se recupera.
            if runtime.viewer.is_some() {
                screen::mirror();
            }
            println!("NANO shell=ready");
            shell.prompt(&mut Serial, &mut runtime.files);
        }
        // La orden que tecleada o pendiente toca ejecutar.
        let mut next = None;
        if runtime.foreground() && runtime.job.as_ref().is_some_and(|j| j.status.is_some()) {
            if let Some(mut job) = runtime.reap() {
                pending.append(&mut job.input.queue);
                job.report(&mut Serial);
                runtime.files.status = job.code();
            }
            next = shell.resume(&mut Serial, &mut runtime.files);
        }
        let mut typed = false;
        if next.is_none()
            && open
            && !runtime.foreground()
            && let Some(byte) = pending.pop_front().or_else(screen::key)
        {
            nano_kernel::system::set_clock(arch::rtc(), arch::counter() / frequency);
            next = shell.feed(byte, &mut Serial, &mut runtime.files);
            typed = true;
        }
        let mut ends = false;
        while let Some(command) = next.take() {
            ends = matches!(command, Command::Exit | Command::Poweroff);
            runtime.execute(command, &mut Serial);
            if ends || runtime.foreground() {
                break;
            }
            next = shell.resume(&mut Serial, &mut runtime.files);
        }
        if ends {
            break;
        }
        if typed {
            continue;
        }
        // Dormir hasta el siguiente tick.
        while TICKS.load(Ordering::Relaxed) == seen && !runtime.scheduler.any_ready() {
            arch::idle();
        }
        seen = TICKS.load(Ordering::Relaxed);
    }
    arch::timer_stop();
    crate::devices::shutdown();
    for process in &runtime.processes {
        for &frame in &process.frames {
            let _ = runtime.frames.free(frame);
        }
    }
}
