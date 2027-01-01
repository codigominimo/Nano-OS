//! Procesos de usuario: espacio de direcciones propio, carga desde el initrd,
//! cambio de contexto y llamadas al sistema.
//!
//! Hay una sola pila de kernel y el kernel no es interrumpible: cambiar de
//! proceso es sustituir el [`Frame`] de la interrupción y el CR3.

use crate::console::{self, Keys};
use crate::cpu::Frame;
use crate::modules::{usb_input, virtio_gpu, virtio_input};
use crate::paging::{Paging, Physical, Walk};
use crate::serial::Serial;
use crate::uefi::Display;
use crate::{Exclusive, heap, ps2, timer, vmmouse};
use alloc::boxed::Box;
use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_abi::OUTPUT_BYTES;
use nano_abi::input::{self, pack};
use nano_abi::tr;
use nano_abi::{DISPLAY_BASE, MESSAGE_BYTES, MODEL_BASE, REQUEST_BYTES, RESPONSE_BYTES};
use nano_abi::{HEAP_BASE, STACK_ROOM};
use nano_abi::{USER_BASE, USER_END, call, error};
use nano_kernel::app::{self, Exit, Input, Job};
use nano_kernel::audit::{self, Kind};
use nano_kernel::elf;
use nano_kernel::input::{Decoder, Queue};
use nano_kernel::memory::{FrameAllocator, PAGE_SIZE};
use nano_kernel::net::{PORT, Service};
use nano_kernel::pager::{Program, Space};
use nano_kernel::paging_x86_64::{Mapper, NO_EXECUTE, USER, WRITE};
use nano_kernel::pe;
use nano_kernel::process::{Scheduler, SendError, State};
use nano_kernel::quota::{self, Quota};
use nano_kernel::security;
use nano_kernel::shell::{self, Command, Output, Shell};
use nano_kernel::web;
use nano_kernel::{files::Files, install::Disk};

/// Un proceso que consume más CPU se da por perdido (ticks de 10 ms): el
/// arranque tiene que terminar.
const TICK_BUDGET: u32 = 100;
/// Quien abre el modelo calcula durante mucho más tiempo.
const MODEL_TICK_BUDGET: u32 = 6000;
const STACK_PAGES: u64 = 8;
/// Huecos del espacio de direcciones: la imagen llega hasta la pantalla, y esta
/// hasta el modelo. Dentro, manda la memoria que haya.
const IMAGE_ROOM: u64 = DISPLAY_BASE - USER_BASE;
const LOG_BYTES: u64 = 128;
const DISPLAY_ROOM: u64 = MODEL_BASE - DISPLAY_BASE;
/// Sin caché: es memoria del dispositivo (PWT y PCD).
const UNCACHED: u64 = 0x18;

/// La consola del kernel junto a los programas.
#[derive(Default)]
struct Terminal {
    shell: Shell,
    keys: Keys,
    shown: bool,
    quit: bool,
    /// Teclas que una aplicación dejó sin leer.
    pending: VecDeque<u8>,
}

impl Terminal {
    fn key(&mut self) -> Option<u8> {
        self.pending.pop_front().or_else(|| self.keys.key())
    }
}

struct Process {
    name: String,
    root: u64,
    /// Todos sus marcos: tablas, código, datos y pila.
    frames: Vec<u64>,
    context: Box<Frame>,
    /// El programa que se carga según se usa: solo las aplicaciones de disco.
    pager: Option<Program>,
}

/// Las páginas de una aplicación, para el paginador.
struct UserSpace<'a, 'r> {
    frames: &'a mut FrameAllocator<'r>,
    owned: &'a mut Vec<u64>,
    root: u64,
    spare: u64,
    /// Marcos que puede tener la aplicación, por su cuota.
    limit: u64,
}

impl Space for UserSpace<'_, '_> {
    fn mapped(&mut self, page: u64) -> bool {
        Mapper::from_root(self.root)
            .lookup(&mut Walk, page)
            .is_some()
    }

    fn fresh(&mut self) -> Option<u64> {
        if self.frames.free_bytes() <= self.spare || self.owned.len() as u64 >= self.limit {
            return None;
        }
        let frame = self.frames.alloc()?;
        self.owned.push(frame);
        Some(frame)
    }

    fn unmap(&mut self, page: u64) {
        Mapper::from_root(self.root).unmap(&mut Walk, page);
        // SAFETY: invalidar una traducción no tiene otros efectos.
        unsafe { asm!("invlpg [{}]", in(reg) page, options(nostack)) };
    }

    fn available(&mut self) -> u64 {
        let left = self.limit.saturating_sub(self.owned.len() as u64);
        let free = self.frames.free_bytes().saturating_sub(self.spare);
        free.min(left.saturating_mul(PAGE_SIZE))
    }

    fn release(&mut self, frames: &BTreeSet<u64>) {
        self.owned.retain(|f| !frames.contains(f));
        release(self.frames, &frames.iter().copied().collect::<Vec<_>>());
    }

    fn bytes(&mut self, frame: u64) -> &mut [u8] {
        // SAFETY: marco del proceso, mapeado en identidad y sin más usos.
        unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE_SIZE as usize) }
    }

    fn map(&mut self, page: u64, frame: u64, write: bool, execute: bool) -> bool {
        let flags = match (write, execute) {
            (true, _) => WRITE | NO_EXECUTE,
            (false, true) => 0,
            (false, false) => NO_EXECUTE,
        };
        let mut tables = Physical::owning(self.frames, self.owned);
        Mapper::from_root(self.root)
            .map_page(&mut tables, page, frame, flags | USER)
            .is_ok()
    }
}

struct Runtime {
    processes: Vec<Process>,
    scheduler: Scheduler,
    /// El kernel, mientras hay procesos en marcha.
    kernel: Option<Box<Frame>>,
    kernel_root: u64,
    exited: usize,
    killed: usize,
    net: Option<&'static mut Service>,
    /// El proceso que atiende la red.
    listener: Option<usize>,
    /// Para mapear la pantalla durante una llamada.
    frame_allocator: *mut FrameAllocator<'static>,
    display: Option<Display>,
    /// El proceso dueño de pantalla y entrada.
    viewer: Option<usize>,
    decoder: Decoder,
    events: Queue,
    terminal: Option<Terminal>,
    model: Option<&'static [u8]>,
    /// Proceso que abrió el modelo y en qué tick.
    reader: Option<(usize, u64)>,
    /// Los discos, para las órdenes de archivos.
    files: Files,
    paging: *const Paging,
    /// La aplicación en primer plano y el hueco de proceso que usan.
    job: Option<Job>,
    slot: Option<usize>,
    /// Memoria que las pilas no pueden tocar.
    spare: u64,
    /// El tic en que la aplicación deja de dormir.
    sleep: Option<u64>,
    /// El tic desde el que toca guardar el registro de seguridad.
    log_due: u64,
    /// La cuota de la aplicación en marcha y los tics de CPU que lleva.
    quota: Quota,
    cpu_used: u64,
    /// El monitor y por dónde va en el registro.
    watcher: Option<usize>,
    watched: u64,
    /// El detector y por dónde va.
    detector: Option<usize>,
    detected: u64,
    /// Los programas del arranque: los servicios que se pueden volver a abrir.
    images: Vec<(&'static str, &'static [u8])>,
    /// El teclado mientras dura una orden de red, y lo tecleado que no era
    /// Ctrl+C.
    watching: Keys,
    typed_ahead: VecDeque<u8>,
    /// Archivos que se están enviando: respuesta, ruta, enviado y tamaño.
    transfers: Vec<(u32, String, u64, u64)>,
    /// Se pidió `setup-nano`: al cerrar la sesión se abre el instalador.
    setup: bool,
}

static RUNTIME: Exclusive<*mut Runtime> = Exclusive(UnsafeCell::new(core::ptr::null_mut()));

/// Anota un evento de seguridad causado por un proceso.
fn is_probe(kind: Kind) -> bool {
    kind == Kind::PortBlocked
}

fn record(kind: Kind, pid: usize, value: u64) {
    audit::LOG.emit(timer::ticks() / timer::HZ, kind, pid as u32, value);
}

/// Solo lo llaman los manejadores, que no se interrumpen entre sí.
fn runtime() -> &'static mut Runtime {
    // SAFETY: `run` publica el puntero mientras puede haber procesos.
    let pointer = unsafe { *RUNTIME.0.get() };
    assert!(!pointer.is_null(), "process interrupt without processes");
    // SAFETY: acceso exclusivo, ver arriba.
    unsafe { &mut *pointer }
}

fn load_root(root: u64) {
    // SAFETY: las tablas de todos los procesos contienen las del kernel.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack)) };
}

/// Memoria para el volumen de la sesión live: una octava parte de la libre,
/// o menos si está troceada.
fn session_volume(frames: &mut FrameAllocator<'static>) -> Option<&'static mut [u8]> {
    let size = PAGE_SIZE as usize;
    let mut pages = frames.free_bytes() as usize / 8 / size;
    while pages > 0 {
        if let Some(base) = frames.alloc_contiguous(pages) {
            // SAFETY: marcos recién reservados, mapeados en identidad y sin
            // otro uso; no se devuelven nunca.
            return Some(unsafe { core::slice::from_raw_parts_mut(base as *mut u8, pages * size) });
        }
        pages /= 2;
    }
    None
}

/// Crea un proceso por programa y vuelve cuando ya ninguno puede avanzar.
///
/// # Safety
/// Tablas propias, IDT y temporizador listos.
#[allow(clippy::too_many_arguments)]
pub unsafe fn run(
    frames: &mut FrameAllocator<'static>,
    paging: &Paging,
    programs: &[(&'static str, &'static [u8])],
    net: Option<&'static mut Service>,
    display: Option<Display>,
    model: Option<&'static [u8]>,
    console: bool,
    disks: Vec<Box<dyn Disk>>,
) -> Option<Vec<Box<dyn Disk>>> {
    let mut setup = None;
    let live = crate::cpu::LIVE.load(core::sync::atomic::Ordering::Relaxed);
    // Antes de medir: el volumen de la sesión live no se devuelve.
    let memory = live.then(|| session_volume(frames)).flatten();
    let free_before = frames.free_bytes();
    let heap_before = heap::used_bytes();
    {
        let mut runtime = Box::new(Runtime {
            processes: Vec::new(),
            images: programs.to_vec(),
            typed_ahead: VecDeque::new(),
            watching: Keys::default(),
            scheduler: Scheduler::default(),
            kernel: None,
            kernel_root: paging.root(),
            exited: 0,
            killed: 0,
            net,
            listener: None,
            frame_allocator: core::ptr::null_mut(),
            display,
            viewer: None,
            decoder: Decoder::default(),
            events: Queue::default(),
            terminal: console.then(Terminal::default),
            model,
            reader: None,
            files: {
                let mut files = Files::new(disks);
                files.trust(crate::packages::signed);
                if live {
                    files.live();
                    if let Some(memory) = memory
                        && files.memory(memory)
                    {
                        let _ = writeln!(Serial, "NANO live.volume=/0");
                    }
                } else if let Some(anchor) = crate::nvram::anchor() {
                    files.anchor_in(Box::new(anchor));
                }
                files
            },
            paging,
            job: None,
            slot: None,
            spare: free_before / 16,
            sleep: None,
            log_due: 0,
            quota: Quota::default(),
            cpu_used: 0,
            watcher: None,
            watched: 0,
            detector: None,
            detected: 0,
            transfers: Vec::new(),
            setup: false,
        });
        for &(program, image) in programs {
            let mut owned = Vec::new();
            let pid = runtime.processes.len() + 1;
            match load(frames, paging, &mut owned, image) {
                Ok((root, entry, stack)) => {
                    runtime.scheduler.spawn();
                    runtime.processes.push(Process {
                        name: String::from(program),
                        root,
                        frames: owned,
                        context: Box::new(Frame::user(entry, stack, pid as u64)),
                        pager: None,
                    });
                    let _ = writeln!(Serial, "NANO process.spawn pid={pid} name={program}");
                }
                Err(reason) => {
                    release(frames, &owned);
                    let _ = writeln!(Serial, "NANO process.rejected name={program} {reason}");
                }
            }
        }

        // Desde aquí solo las llamadas usan el asignador, hasta salir del bucle.
        runtime.frame_allocator = &mut *frames;

        // SAFETY: `runtime` sigue vivo hasta después de volver de `int 0x31`,
        // que no retorna mientras quede un proceso preparado.
        unsafe {
            *RUNTIME.0.get() = &mut *runtime;
            crate::power::watch(true);
            loop {
                asm!("int 0x31");
                // Nadie preparado: si alguien espera un dispositivo, dormir
                // hasta que llegue algo.
                if !runtime.waiting() && !runtime.console_open() {
                    break;
                }
                while !runtime.scheduler.any_ready() && !runtime.quit() {
                    runtime.poll();
                    crate::power::check_button();
                    crate::power::watch(true);
                    #[cfg(feature = "selftest-hang")]
                    if timer::ticks() > 500 {
                        // Colgado sin interrupciones: debe actuar el watchdog.
                        loop {
                            core::hint::spin_loop();
                        }
                    }
                    runtime.console();
                    if !runtime.scheduler.any_ready() && !runtime.quit() {
                        timer::idle();
                    }
                }
                if runtime.quit() {
                    break;
                }
            }
            *RUNTIME.0.get() = core::ptr::null_mut();
            crate::power::watch(false);
        }

        for index in 0..runtime.processes.len() {
            let pid = index + 1;
            if runtime.scheduler.state(pid) == Some(State::Blocked) {
                let name = &runtime.processes[index].name;
                let _ = writeln!(
                    Serial,
                    "NANO process.killed pid={pid} name={name} reason=blocked"
                );
                runtime.killed += 1;
            }
            release(frames, &runtime.processes[index].frames);
        }
        for event in audit::LOG.events() {
            let _ = writeln!(Serial, "NANO audit {event}");
        }
        let _ = writeln!(
            Serial,
            "NANO processes exited={} killed={}",
            runtime.exited, runtime.killed
        );
        if runtime.setup {
            let files = core::mem::replace(&mut runtime.files, Files::new(Vec::new()));
            setup = Some(files.into_disks());
        }
    }
    let leaked =
        free_before - frames.free_bytes() + heap::used_bytes().saturating_sub(heap_before) as u64;
    let _ = writeln!(Serial, "NANO processes.leaked_bytes={leaked}");
    setup
}

fn release(frames: &mut FrameAllocator, owned: &[u64]) {
    for &frame in owned {
        assert!(frames.free(frame).is_ok(), "process frame already free");
    }
}

/// Reserva un marco a cero, anotado en `owned`, y lo mapea para el usuario.
fn map_user(
    mapper: &mut Mapper,
    frames: &mut FrameAllocator,
    owned: &mut Vec<u64>,
    address: u64,
    flags: u64,
) -> Result<u64, &'static str> {
    let frame = frames.alloc().ok_or("out of memory")?;
    owned.push(frame);
    // SAFETY: marco recién reservado y mapeado en identidad.
    unsafe { core::ptr::write_bytes(frame as *mut u8, 0, PAGE_SIZE as usize) };
    let mut tables = Physical::owning(frames, owned);
    mapper
        .map_page(&mut tables, address, frame, flags | USER)
        .map_err(|_| "could not map")?;
    Ok(frame)
}

/// Espacio de direcciones con la imagen y la pila. Devuelve raíz, entrada y pila.
fn load(
    frames: &mut FrameAllocator,
    paging: &Paging,
    owned: &mut Vec<u64>,
    file: &[u8],
) -> Result<(u64, u64, u64), &'static str> {
    let image = pe::parse(file).ok_or("not a 64-bit PE image")?;
    if image.base != USER_BASE || image.entry >= IMAGE_ROOM {
        return Err("invalid base or entry point");
    }
    let mut sections = Vec::new();
    for s in image.sections() {
        let end = s.address.saturating_add(s.size);
        if !s.address.is_multiple_of(PAGE_SIZE)
            || s.address == 0
            || end > IMAGE_ROOM
            || (s.write && s.execute)
        {
            return Err("invalid section");
        }
        let data = file
            .get(s.file_offset as usize..)
            .and_then(|rest| rest.get(..s.file_size.min(s.size) as usize))
            .ok_or("section outside the file")?;
        sections.push((s.address, s.size, data, s.write, s.execute));
    }
    let entry = image.entry;
    let mut mapper = paging
        .fork(&mut Physical::owning(frames, owned))
        .map_err(|_| "out of memory")?;

    for (start, size, data, write, execute) in sections {
        let flags = match (write, execute) {
            (true, _) => WRITE | NO_EXECUTE,
            (false, true) => 0,
            (false, false) => NO_EXECUTE,
        };
        for offset in (0..size).step_by(PAGE_SIZE as usize) {
            let address = USER_BASE + start + offset;
            let frame = map_user(&mut mapper, frames, owned, address, flags)?;
            let chunk = data.get(offset as usize..).unwrap_or_default();
            let chunk = &chunk[..chunk.len().min(PAGE_SIZE as usize)];
            // SAFETY: el marco es propio y el trozo no pasa de una página.
            unsafe {
                core::ptr::copy_nonoverlapping(chunk.as_ptr(), frame as *mut u8, chunk.len());
            }
        }
    }
    // La página bajo la pila queda sin mapear.
    for page in 1..=STACK_PAGES {
        let address = USER_END - page * PAGE_SIZE;
        map_user(&mut mapper, frames, owned, address, WRITE | NO_EXECUTE)?;
    }
    // Como tras un `call` en la ABI Windows: hueco de sombra y retorno.
    Ok((mapper.root(), USER_BASE + entry, USER_END - 40))
}

/// El espacio de una aplicación: la pila; lo demás se carga al usarlo.
fn empty_space(
    frames: &mut FrameAllocator,
    paging: &Paging,
    owned: &mut Vec<u64>,
) -> Result<(u64, u64), &'static str> {
    let mut mapper = paging
        .fork(&mut Physical::owning(frames, owned))
        .map_err(|_| "out of memory")?;
    for page in 1..=STACK_PAGES {
        let address = USER_END - page * PAGE_SIZE;
        map_user(&mut mapper, frames, owned, address, WRITE | NO_EXECUTE)?;
    }
    Ok((mapper.root(), USER_END - 40))
}

/// Copia entre el kernel y el proceso, página a página, comprobando que cada una
/// es suya (y escribible si se escribe). Nunca usa la dirección del usuario.
fn user_copy(root: u64, address: u64, buffer: &mut [u8], write: bool) -> bool {
    let Some(end) = address.checked_add(buffer.len() as u64) else {
        return false;
    };
    if address < USER_BASE || end > USER_END {
        return false;
    }
    let mapper = Mapper::from_root(root);
    let needed = USER | if write { WRITE } else { 0 };
    let mut done = 0;
    while done < buffer.len() {
        let at = address + done as u64;
        let Some(page) = mapper.lookup(&mut Walk, at) else {
            return false;
        };
        if page.flags & needed != needed {
            return false;
        }
        let length = (buffer.len() - done).min((PAGE_SIZE - at % PAGE_SIZE) as usize);
        let physical = page.physical as *mut u8;
        let kernel = buffer[done..done + length].as_mut_ptr();
        // SAFETY: el marco es del proceso y está mapeado en identidad.
        unsafe {
            if write {
                core::ptr::copy_nonoverlapping(kernel, physical, length);
            } else {
                core::ptr::copy_nonoverlapping(physical, kernel, length);
            }
        }
        done += length;
    }
    true
}

impl Runtime {
    /// ¿Hay alguien bloqueado esperando la red o la entrada?
    fn waiting(&self) -> bool {
        let sleeping = self.sleep.and(self.job.as_ref().map(|job| job.pid));
        [self.listener, self.viewer, sleeping]
            .into_iter()
            .flatten()
            .any(|pid| self.scheduler.state(pid) == Some(State::Blocked))
    }

    /// Atiende los dispositivos y despierta a quien esperaba.
    fn poll(&mut self) {
        if let Some(net) = &mut self.net {
            net.poll(timer::ticks());
            // Lo que cada cliente ya puede recibir de su archivo.
            let files = &mut self.files;
            self.transfers.retain_mut(|(id, path, sent, size)| {
                let Some(room) = net.room(*id) else {
                    return false;
                };
                let length = (room as u64).min(*size - *sent) as usize;
                if length == 0 && *sent < *size {
                    return true;
                }
                // Si el archivo cambió o no se lee, la respuesta se corta aquí.
                let data = web::read(files, path, *sent, length).unwrap_or_default();
                *sent += data.len() as u64;
                let last = *sent >= *size || data.len() < length;
                net.feed(*id, &data, last);
                !last
            });
            if net.request().is_some()
                && let Some(pid) = self.listener
            {
                self.scheduler.wake(pid);
            }
        }
        if let Some(pid) = self.watcher
            && audit::LOG.next_alert(self.watched).is_some()
        {
            self.scheduler.wake(pid);
        }
        if let Some(pid) = self.detector
            && audit::LOG.next(self.detected, is_probe).is_some()
        {
            self.scheduler.wake(pid);
        }
        if self.sleep.is_some_and(|until| timer::ticks() >= until)
            && let Some(job) = &self.job
        {
            self.scheduler.wake(job.pid);
        }
        // Un programa terminado ya no recibe la entrada: es de la consola.
        let alive = |&pid: &usize| self.scheduler.state(pid) != Some(State::Finished);
        if let Some(pid) = self.viewer.filter(alive) {
            let absolute = vmmouse::poll(|event| self.events.push(event));
            ps2::poll(&mut self.decoder, &mut self.events, absolute);
            usb_input::poll(|event| self.events.push(event));
            crate::i2c::poll(|event| self.events.push(event));
            crate::usb_old::poll(|event| self.events.push(event));
            virtio_input::poll(|event| self.events.push(event));
            virtio_gpu::present(false);
            if self.foreground(pid) {
                // Una aplicación también se maneja por el puerto serie.
                while let Some(byte) = crate::serial::read() {
                    let byte = if byte == b'\r' { b'\n' } else { byte };
                    self.events.push(input::Event::Key(byte));
                }
                if self.events.take_interrupt() {
                    let _ = writeln!(Serial, "^C");
                    self.scheduler.finish(pid);
                    self.ended(pid, Exit::Killed);
                    self.killed += 1;
                    return;
                }
            }
            if !self.events.is_empty() {
                self.scheduler.wake(pid);
            }
        }
    }

    /// ¿Atiende la consola? Cuando ningún programa tiene la pantalla.
    fn console_open(&self) -> bool {
        let gone = |pid| self.scheduler.state(pid) == Some(State::Finished);
        self.terminal.is_some() && self.viewer.is_none_or(gone)
    }

    fn quit(&self) -> bool {
        self.terminal.as_ref().is_some_and(|t| t.quit)
    }

    /// ¿Es `pid` la aplicación que se lanzó desde la consola?
    fn foreground(&self, pid: usize) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| job.caller.is_none() && job.pid == pid)
    }

    /// Recoge lo tecleado para la aplicación de consola: Ctrl+C la para.
    fn keyboard(&mut self) {
        if !self.console_open() {
            return;
        }
        let Some(terminal) = &mut self.terminal else {
            return;
        };
        let running = |job: &&mut Job| job.caller.is_none() && job.status.is_none();
        let Some(job) = self.job.as_mut().filter(running) else {
            return;
        };
        let pid = job.pid;
        while let Some(byte) = terminal.key() {
            if job.input.receive(byte) {
                let _ = writeln!(Serial, "^C");
                self.scheduler.finish(pid);
                self.ended(pid, Exit::Killed);
                self.killed += 1;
                return;
            }
        }
        if job.input.line(&mut Serial) {
            self.scheduler.wake(pid);
        }
    }

    /// Lo tecleado en la consola, sin esperar.
    fn console(&mut self) {
        if !self.console_open() {
            return;
        }
        // Sin órdenes, el registro va a disco como mucho cada minuto: una
        // avalancha de la red no gasta la memoria del firmware.
        if timer::ticks() >= self.log_due {
            self.log_due = timer::ticks() + 60 * timer::HZ;
            audit::save(&mut self.files);
        }
        self.ship();
        let Some(mut terminal) = self.terminal.take() else {
            return;
        };
        if !terminal.shown {
            terminal.shown = true;
            // El programa que tenía la pantalla ha terminado: se recupera.
            if self.viewer.is_some()
                && let Some(screen) = self.display
            {
                // SAFETY: el kernel la mapeó al arrancar.
                unsafe { console::mirror(screen) };
            }
            let _ = writeln!(Serial, "NANO shell=ready");
            terminal.shell.prompt(&mut Serial, &mut self.files);
        }
        // Con una aplicación en primer plano, el teclado es suyo.
        if let Some(job) = self.job.as_ref().filter(|job| job.caller.is_none()) {
            if job.status.is_none() {
                self.terminal = Some(terminal);
                self.keyboard();
                return;
            }
            if let Some(mut job) = self.reap() {
                terminal.pending.append(&mut job.input.queue);
                job.report(&mut Serial);
                self.files.status = job.code();
            }
            let next = terminal.shell.resume(&mut Serial, &mut self.files);
            self.commands(&mut terminal, next);
        }
        while !terminal.quit
            && self.job.is_none()
            && let Some(byte) = terminal.key()
        {
            let now = crate::power::clock().map_or(0, |t| {
                let [month, day, hour] = [t.month, t.day, t.hour].map(u64::from);
                let [minute, second] = [t.minute, t.second].map(u64::from);
                nano_kernel::system::epoch(u64::from(t.year), month, day, hour, minute, second)
            });
            nano_kernel::system::set_clock(now, timer::ticks() / 100);
            let next = terminal.shell.feed(byte, &mut Serial, &mut self.files);
            self.commands(&mut terminal, next);
        }
        self.terminal = Some(terminal);
    }

    /// Copia en otra máquina lo que se acaba de anotar, si la política lo pide.
    fn ship(&mut self) {
        if self.files.outbox.is_empty() {
            return;
        }
        let lines = core::mem::take(&mut self.files.outbox);
        if let Some(net) = &mut self.net
            && let Some(to) = audit::remote(&mut self.files)
            && !net.syslog(to, &lines)
        {
            let _ = writeln!(Serial, "NANO log.remote=unreachable");
        }
    }

    /// Ejecuta `next` y lo que quede de su línea, hasta una aplicación.
    fn commands(&mut self, terminal: &mut Terminal, mut next: Option<Command>) {
        while let Some(command) = next.take() {
            let exit = command == Command::Exit;
            self.execute(command, &mut Serial);
            if exit || self.setup {
                terminal.quit = true;
                break;
            }
            if self.job.is_some() {
                break;
            }
            next = terminal.shell.resume(&mut Serial, &mut self.files);
        }
        // Lo que se tecleó mientras duraba una orden de red.
        terminal.pending.append(&mut self.typed_ahead);
    }

    fn running(&self, pid: usize) -> bool {
        self.scheduler.state(pid) != Some(State::Finished)
    }

    /// El pid del servicio `name`.
    fn named(&self, name: &str) -> Option<usize> {
        self.images.iter().find(|i| i.0 == name)?;
        let found = self.processes.iter().position(|p| p.name == name);
        found.map(|at| at + 1)
    }

    /// Para un servicio y devuelve su memoria.
    fn stop(&mut self, pid: usize) {
        self.scheduler.finish(pid);
        for waiting in [&mut self.listener, &mut self.watcher, &mut self.detector] {
            if *waiting == Some(pid) {
                *waiting = None;
            }
        }
        // SAFETY: como en `reap`; la consola corre con las tablas del kernel.
        let frames = unsafe { &mut *self.frame_allocator };
        release(
            frames,
            &core::mem::take(&mut self.processes[pid - 1].frames),
        );
        let name = &self.processes[pid - 1].name;
        let _ = writeln!(Serial, "NANO process.stopped pid={pid} name={name}");
    }

    /// Vuelve a abrir el servicio parado `pid`, con el mismo número.
    fn restart(&mut self, pid: usize) -> Result<(), &'static str> {
        let name = self.processes[pid - 1].name.clone();
        let found = self.images.iter().find(|i| i.0 == name);
        let image = found.ok_or("not a service")?.1;
        // SAFETY: como en `stop`.
        let (frames, paging) = unsafe { (&mut *self.frame_allocator, &*self.paging) };
        // Lo que dejó al terminar solo.
        release(
            frames,
            &core::mem::take(&mut self.processes[pid - 1].frames),
        );
        let mut owned = Vec::new();
        let (root, entry, stack) = match load(frames, paging, &mut owned, image) {
            Ok(loaded) => loaded,
            Err(reason) => {
                release(frames, &owned);
                return Err(reason);
            }
        };
        self.processes[pid - 1] = Process {
            name,
            root,
            frames: owned,
            context: Box::new(Frame::user(entry, stack, pid as u64)),
            pager: None,
        };
        self.scheduler.reuse(pid);
        Ok(())
    }

    fn service(&mut self, line: &[u8], out: &mut impl Write) {
        use nano_kernel::services::Action;
        let Some(action) = nano_kernel::services::parse(line) else {
            return;
        };
        let changes = !matches!(action, Action::List | Action::Status(_));
        if changes && !nano_kernel::is_admin(&mut self.files) {
            self.files.status = 1;
            let _ = writeln!(out, "{}", tr!("permission denied", "permiso denegado"));
            return;
        }
        let state = |running| if running { "running" } else { "stopped" };
        let (pid, action) = match action {
            Action::List => {
                for &(name, _) in &self.images {
                    if let Some(pid) = self.named(name) {
                        let _ = writeln!(out, "  {name} {}", state(self.running(pid)));
                    }
                }
                return;
            }
            Action::Kill(pid) => {
                let found = (1..=self.processes.len()).contains(&pid) && self.running(pid);
                (found.then_some(pid), action)
            }
            Action::Status(name)
            | Action::Start(name)
            | Action::Stop(name)
            | Action::Restart(name) => (self.named(name), action),
        };
        let Some(pid) = pid else {
            self.files.status = 1;
            let _ = writeln!(out, "{}", tr!("no such process", "no existe ese proceso"));
            return;
        };
        match action {
            Action::Kill(_) => self.stop(pid),
            Action::Stop(_) if self.running(pid) => self.stop(pid),
            Action::Restart(_) | Action::Start(_) => {
                if matches!(action, Action::Restart(_)) && self.running(pid) {
                    self.stop(pid);
                }
                if !self.running(pid)
                    && let Err(reason) = self.restart(pid)
                {
                    self.files.status = 1;
                    let _ = writeln!(out, "systemctl: {reason}");
                }
            }
            Action::Status(name) => {
                let running = self.running(pid);
                // Como en Linux: 3 si está parado.
                self.files.status = if running { 0 } else { 3 };
                let _ = writeln!(out, "{name} pid={pid} {}", state(running));
            }
            _ => {}
        }
    }

    fn execute(&mut self, command: Command, out: &mut impl Write) {
        // Antes de cada orden, y así antes de apagar: que no se pierda nada.
        audit::save(&mut self.files);
        self.ship();
        match command {
            Command::Memory => {
                // SAFETY: solo se lee; las llamadas no corren a la vez.
                let free = unsafe { (*self.frame_allocator).free_bytes() };
                let _ = writeln!(out, "NANO mem.free_kib={}", free / 1024);
            }
            Command::Network(line) => {
                let net = self.net.as_deref_mut();
                let (keys, ahead) = (&mut self.watching, &mut self.typed_ahead);
                let mut interrupted = || {
                    while let Some(byte) = keys.key() {
                        if byte == 3 {
                            return true;
                        }
                        ahead.push_back(byte);
                    }
                    false
                };
                let files = &mut self.files;
                nano_kernel::network_command(net, files, line.bytes(), &mut interrupted, out);
            }
            Command::Service(line) => self.service(line.bytes(), out),
            Command::Services => {
                let running = |pid: &usize| self.scheduler.state(*pid) != Some(State::Finished);
                for pid in (1..=self.processes.len()).filter(running) {
                    let name = &self.processes[pid - 1].name;
                    let _ = writeln!(out, "  {pid} {name}");
                }
            }
            Command::Reboot => {
                crate::hardware::shutdown();
                crate::cpu::reboot()
            }
            Command::Poweroff => crate::power::off(),
            Command::Remove(line) => {
                let admin = nano_kernel::is_admin(&mut self.files);
                crate::hardware::remove(line.bytes(), admin, out);
            }
            Command::Exit => {}
            Command::Setup => {
                let admin = nano_kernel::is_admin(&mut self.files);
                let live = crate::cpu::LIVE.load(core::sync::atomic::Ordering::Relaxed);
                self.setup = live && admin;
                if !self.setup {
                    self.files.status = 1;
                    let why = match live {
                        true => tr!("permission denied", "permiso denegado"),
                        false => tr!("only in the live session", "solo en la sesión live"),
                    };
                    let _ = writeln!(out, "setup-nano: {why}");
                }
            }
            Command::File(line) => self.files.run(line.bytes(), out),
            Command::Run(line) => {
                if !self.start(line.bytes(), None, &mut Serial) {
                    self.files.status = 127;
                }
            }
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
        // SAFETY: `run` no usa el asignador mientras hay procesos en marcha.
        let frames = unsafe { &mut *self.frame_allocator };
        release(
            frames,
            &core::mem::take(&mut self.processes[job.pid - 1].frames),
        );
        self.sleep = None;
        // Su hueco se reutiliza: la pantalla vuelve a la consola.
        if self.viewer == Some(job.pid) {
            self.viewer = None;
            self.events = Queue::default();
            self.decoder = Decoder::default();
            if let Some(screen) = self.display {
                // SAFETY: el kernel la mapeó al arrancar.
                unsafe { console::mirror(screen) };
            }
        }
        Some(job)
    }

    /// Carga desde un disco la aplicación de `line` y la deja lista.
    fn start(&mut self, line: &[u8], caller: Option<usize>, out: &mut dyn Write) -> bool {
        if self.job.is_some() {
            let _ = writeln!(out, "busy");
            return false;
        }
        let Some(launch) = app::fetch(&mut self.files, line, elf::X86_64, out) else {
            return false;
        };
        let (name, program) = (launch.name, launch.program);
        let pid = self.slot.unwrap_or(self.processes.len() + 1);
        let mut owned = Vec::new();
        // SAFETY: como en `reap`; las tablas del kernel no se mueven.
        let (frames, paging) = unsafe { (&mut *self.frame_allocator, &*self.paging) };
        let (root, stack) = match empty_space(frames, paging, &mut owned) {
            Ok(loaded) => loaded,
            Err(reason) => {
                release(frames, &owned);
                let _ = writeln!(out, "{name}: {reason}");
                return false;
            }
        };
        let process = Process {
            name: name.clone(),
            root,
            frames: owned,
            context: Box::new(Frame::user(program.entry, stack, pid as u64)),
            pager: None,
        };
        let source = program.path.clone();
        self.quota = quota::of(&mut self.files, &name);
        self.cpu_used = 0;
        let process = Process {
            pager: Some(program),
            ..process
        };
        if self.slot.replace(pid).is_some() {
            self.processes[pid - 1] = process;
            self.scheduler.reuse(pid);
        } else {
            self.processes.push(process);
            self.scheduler.spawn();
        }
        let _ = writeln!(Serial, "NANO process.spawn pid={pid} name={name}");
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

    fn application(&self, pid: usize) -> bool {
        self.job.as_ref().is_some_and(|job| job.pid == pid)
    }

    fn frame_limit(&self, pid: usize) -> u64 {
        let memory = self.quota.memory.filter(|_| self.application(pid));
        memory.map_or(u64::MAX, |bytes| bytes / PAGE_SIZE)
    }

    /// Anota que `pid` quiso pasar de su cuota de memoria, si es que la tiene.
    fn over_memory(&self, pid: usize) {
        if let Some(bytes) = self.quota.memory.filter(|_| self.application(pid)) {
            record(Kind::Quota, pid, bytes);
        }
    }

    /// Hace algo con el paginador de `pid`, si es una aplicación de disco.
    fn paged<R>(
        &mut self,
        pid: usize,
        action: impl FnOnce(&mut Program, &mut Files, &mut UserSpace) -> R,
    ) -> Option<R> {
        let limit = self.frame_limit(pid);
        let process = &mut self.processes[pid - 1];
        let pager = process.pager.as_mut()?;
        let mut space = UserSpace {
            // SAFETY: `run` no usa el asignador mientras hay procesos en marcha.
            frames: unsafe { &mut *self.frame_allocator },
            owned: &mut process.frames,
            root: process.root,
            spare: self.spare,
            limit,
        };
        Some(action(pager, &mut self.files, &mut space))
    }

    /// Carga la página del programa que se ha tocado por primera vez.
    fn page_in(&mut self, address: u64) -> bool {
        let pid = self.scheduler.current();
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
    fn prepare(&mut self, pid: usize, root: u64, number: u64, arguments: [u64; 3]) {
        self.paged(pid, |pager, files, space| {
            for (address, length) in app::buffers(number, arguments) {
                pager.touch(files, space, address, length);
            }
            let mut request = [0; 24];
            if (call::READ_FILE..=call::MKDIR).contains(&number)
                && !matches!(number, call::STAT | call::LIST)
                && user_copy(root, arguments[2], &mut request, false)
            {
                let (address, length) = app::data(&request);
                pager.touch(files, space, address, length);
            }
        });
    }

    /// Amplía la pila del proceso en ejecución hasta `address`, mientras quede
    /// memoria para el resto.
    fn grow_stack(&mut self, address: u64) -> bool {
        if !(USER_END - STACK_ROOM..USER_END).contains(&address) {
            return false;
        }
        // SAFETY: `run` no usa el asignador mientras hay procesos en marcha.
        let frames = unsafe { &mut *self.frame_allocator };
        let pid = self.scheduler.current();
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
        let limit = self.frame_limit(pid);
        let process = &mut self.processes[pid - 1];
        let mut mapper = Mapper::from_root(process.root);
        frames.free_bytes() > self.spare
            && (process.frames.len() as u64) < limit
            && mapper.lookup(&mut Walk, page).is_none()
            && map_user(
                &mut mapper,
                frames,
                &mut process.frames,
                page,
                WRITE | NO_EXECUTE,
            )
            .is_ok()
    }

    /// Mapea la pantalla en el proceso en ejecución.
    fn open_display(&mut self, pid: usize) -> Option<Display> {
        let display = self.display?;
        if self.viewer == Some(pid) {
            return Some(display);
        }
        let bytes = u64::from(display.stride) * u64::from(display.height) * 4;
        if self.viewer.is_some()
            || !display.base.is_multiple_of(PAGE_SIZE)
            || bytes == 0
            || bytes > DISPLAY_ROOM
        {
            return None;
        }
        // SAFETY: `run` no usa el asignador mientras hay procesos en marcha.
        let frames = unsafe { &mut *self.frame_allocator };
        let process = &mut self.processes[pid - 1];
        let mut mapper = Mapper::from_root(process.root);
        for offset in (0..bytes).step_by(PAGE_SIZE as usize) {
            let mut tables = Physical::owning(frames, &mut process.frames);
            let cache = if virtio_gpu::display().is_some() {
                0
            } else {
                UNCACHED
            };
            let flags = USER | WRITE | NO_EXECUTE | cache;
            mapper
                .map_page(
                    &mut tables,
                    DISPLAY_BASE + offset,
                    display.base + offset,
                    flags,
                )
                .ok()?;
        }
        if !ps2::init() {
            let _ = writeln!(Serial, "NANO input=partial no mouse");
        }
        vmmouse::init();
        console::unmirror();
        self.viewer = Some(pid);
        let _ = writeln!(
            Serial,
            "NANO display={}x{} pid={pid}",
            display.width, display.height
        );
        Some(display)
    }
    /// Copia el modelo a marcos propios del proceso, de solo lectura.
    fn open_model(&mut self, pid: usize) -> Option<usize> {
        let model = self.model?;
        if self.reader.is_some() {
            return None;
        }
        // SAFETY: `run` no usa el asignador mientras hay procesos en marcha.
        let frames = unsafe { &mut *self.frame_allocator };
        let process = &mut self.processes[pid - 1];
        let mut mapper = Mapper::from_root(process.root);
        for (index, chunk) in model.chunks(PAGE_SIZE as usize).enumerate() {
            let address = MODEL_BASE + index as u64 * PAGE_SIZE;
            let owned = &mut process.frames;
            let frame = map_user(&mut mapper, frames, owned, address, NO_EXECUTE).ok()?;
            // SAFETY: el marco es nuevo y el trozo no pasa de una página.
            unsafe {
                core::ptr::copy_nonoverlapping(chunk.as_ptr(), frame as *mut u8, chunk.len());
            }
        }
        self.reader = Some((pid, timer::ticks()));
        let length = model.len();
        let _ = writeln!(Serial, "NANO model bytes={length} pid={pid}");
        Some(length)
    }

    fn save(&mut self, frame: &Frame) {
        let pid = self.scheduler.current();
        *self.processes[pid - 1].context = *frame;
    }

    /// Deja en `frame` el siguiente proceso, o el kernel si no queda ninguno.
    fn resume(&mut self, frame: &mut Frame) {
        match self.scheduler.schedule() {
            Some(pid) => {
                let process = &self.processes[pid - 1];
                *frame = *process.context;
                load_root(process.root);
            }
            None => {
                let Some(kernel) = self.kernel.take() else {
                    crate::fail("nowhere to return to");
                };
                *frame = *kernel;
                load_root(self.kernel_root);
            }
        }
    }

    fn kill(&mut self, frame: &mut Frame, reason: core::fmt::Arguments) {
        let pid = self.scheduler.current();
        let name = &self.processes[pid - 1].name;
        let _ = writeln!(Serial, "NANO process.killed pid={pid} name={name} {reason}");
        self.scheduler.finish(pid);
        self.ended(pid, Exit::Killed);
        self.killed += 1;
        self.resume(frame);
    }
}

pub fn enter(frame: &mut Frame) {
    let runtime = runtime();
    runtime.kernel = Some(Box::new(*frame));
    runtime.resume(frame);
}

pub fn preempt(frame: &mut Frame) {
    let runtime = runtime();
    runtime.poll();
    runtime.keyboard();
    let pid = runtime.scheduler.current();
    // Ctrl+C la acaba de parar.
    if runtime.scheduler.state(pid) == Some(State::Finished) {
        return runtime.resume(frame);
    }
    if runtime.application(pid) {
        runtime.cpu_used += 1;
        if let Some(seconds) = runtime.quota.cpu_seconds
            && runtime.cpu_used > seconds.saturating_mul(timer::HZ)
        {
            record(Kind::Quota, pid, seconds);
            return runtime.kill(frame, format_args!("reason=cpu-quota"));
        }
    }
    let budget = match runtime.reader {
        Some((reader, _)) if reader == pid => MODEL_TICK_BUDGET,
        _ => TICK_BUDGET,
    };
    // Lo lanzado desde la consola no tiene tope: se para con Ctrl+C.
    if runtime.scheduler.tick(pid) > budget && !runtime.foreground(pid) {
        return runtime.kill(frame, format_args!("reason=budget"));
    }
    runtime.save(frame);
    runtime.resume(frame);
}

pub fn fault(frame: &mut Frame, cr2: u64) {
    let (vector, error) = (frame.vector, frame.error);
    // Una página del programa o de la pila sin estrenar: se le da y se repite la instrucción.
    if vector == 14 && (runtime().page_in(cr2) || runtime().grow_stack(cr2)) {
        return;
    }
    if vector == 14 {
        let runtime = runtime();
        let pid = runtime.scheduler.current();
        let full = runtime.processes[pid - 1].frames.len() as u64 >= runtime.frame_limit(pid);
        if full {
            runtime.over_memory(pid);
        }
    }
    // CR2 solo tiene sentido en un fallo de página.
    let address = if vector == 14 { cr2 } else { frame.rip };
    runtime().kill(
        frame,
        format_args!("vector={vector} error={error:#x} address={address:#x}"),
    );
}

pub fn syscall(frame: &mut Frame) {
    let runtime = runtime();
    let pid = runtime.scheduler.current();
    let (root, name) = {
        let process = &runtime.processes[pid - 1];
        (process.root, process.name.clone())
    };
    let (first, second, third) = (frame.rdi, frame.rsi, frame.rdx);

    let application = runtime.job.as_ref().is_some_and(|job| job.pid == pid);
    if application && !app::allowed(frame.rax) {
        record(Kind::AppDenied, pid, frame.rax);
        frame.rax = error::DENIED;
        return;
    }
    // La pantalla es de quien la declaró y se lanzó desde la consola.
    if application && frame.rax == call::DISPLAY_OPEN {
        let job = runtime.job.as_ref();
        if !job.is_some_and(|job| job.display) {
            record(Kind::AppDenied, pid, frame.rax);
            frame.rax = error::DENIED;
            return;
        }
        if job.is_some_and(|job| job.caller.is_some()) {
            frame.rax = error::NO_DISPLAY;
            return;
        }
    }
    // Un servicio solo pide lo que tiene declarado.
    if !application && !security::allows(&runtime.processes[pid - 1].name, frame.rax) {
        let name = &runtime.processes[pid - 1].name;
        let _ = writeln!(
            Serial,
            "NANO security.denied pid={pid} name={name} call={}",
            frame.rax
        );
        record(Kind::ServiceDenied, pid, frame.rax);
        frame.rax = error::DENIED;
        return;
    }
    if application {
        runtime.prepare(pid, root, frame.rax, [first, second, third]);
    }
    frame.rax = match frame.rax {
        call::VERSION => nano_abi::VERSION,
        call::MEMORY if application => {
            match runtime.paged(pid, |pager, _, space| pager.resize(space, first)) {
                Some(true) => HEAP_BASE,
                _ => {
                    runtime.over_memory(pid);
                    error::FULL
                }
            }
        }
        call::WRITE if application => {
            let mut text = [0; app::WRITE_BYTES];
            let text = &mut text[..second.min(app::WRITE_BYTES as u64) as usize];
            if !user_copy(root, first, text, false) {
                error::BAD_ADDRESS
            } else {
                if let Some(job) = &mut runtime.job {
                    job.write(text, &mut Serial, OUTPUT_BYTES);
                }
                text.len() as u64
            }
        }
        call::ARGS if application => {
            let args = runtime.job.as_ref().map_or(&[][..], |job| &job.args);
            let mut args = args[..args.len().min(second as usize)].to_vec();
            if user_copy(root, first, &mut args, true) {
                args.len() as u64
            } else {
                error::BAD_ADDRESS
            }
        }
        call::READ_LINE if application => {
            let console = runtime.terminal.is_some();
            let job = runtime.job.as_mut().filter(|job| job.caller.is_none());
            let mut line = alloc::vec![0; second.min(nano_abi::LINE_BYTES as u64) as usize];
            // Se valida el búfer antes de quedarse la línea.
            if !user_copy(root, first, &mut line, false) || !user_copy(root, first, &mut line, true)
            {
                error::BAD_ADDRESS
            } else if let Some(job) = job.filter(|_| console) {
                match job.input.ready.take() {
                    Some(Some(typed)) => {
                        let length = typed.len().min(line.len());
                        line[..length].copy_from_slice(&typed[..length]);
                        user_copy(root, first, &mut line[..length], true);
                        runtime.scheduler.refill(pid);
                        length as u64
                    }
                    Some(None) => error::NO_INPUT,
                    None => {
                        job.input.waiting = true;
                        runtime.scheduler.block(pid);
                        frame.rip -= 2;
                        runtime.save(frame);
                        return runtime.resume(frame);
                    }
                }
            } else {
                error::NO_INPUT
            }
        }
        call::STAT | call::LIST if application => {
            let listing = frame.rax == call::LIST;
            let length = second & u64::from(u32::MAX);
            let mut path = [0; nano_abi::PATH_BYTES];
            if !runtime.job.as_ref().is_some_and(|job| job.reads_files) {
                error::DENIED
            } else if length > path.len() as u64 {
                error::TOO_BIG
            } else if !user_copy(root, first, &mut path[..length as usize], false) {
                error::BAD_ADDRESS
            } else {
                let path = &path[..length as usize];
                let answer = if listing {
                    app::list(&mut runtime.files, path, (second >> 32) as usize)
                } else {
                    app::stat(&mut runtime.files, path).map(|a| a.to_vec())
                };
                match answer {
                    Ok(mut bytes) => {
                        if !user_copy(root, third, &mut bytes, true) {
                            error::BAD_ADDRESS
                        } else {
                            // Cada consulta lee del disco: no cuenta como bucle.
                            runtime.scheduler.refill(pid);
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
            } else if !user_copy(root, first, &mut path[..length], false)
                || !user_copy(root, third, &mut request, false)
            {
                error::BAD_ADDRESS
            } else if let Some(job) = runtime.job.as_mut() {
                let path = &path[..length];
                let copy = |at, data: &mut Vec<u8>, write| user_copy(root, at, data, write);
                let result =
                    app::transfer(&mut runtime.files, job, frame.rax, path, &request, copy);
                // Lee o escribe el disco: no cuenta como bucle.
                runtime.scheduler.refill(pid);
                result
            } else {
                error::DENIED
            }
        }
        call::EXIT => {
            let _ = writeln!(
                Serial,
                "NANO process.exit pid={pid} name={name} code={first}"
            );
            if let Some((_, start)) = runtime.reader.filter(|r| r.0 == pid) {
                let ms = (timer::ticks() - start) * 1000 / timer::HZ;
                let _ = writeln!(Serial, "NANO model.elapsed_ms={ms}");
            }
            runtime.scheduler.finish(pid);
            runtime.exited += 1;
            runtime.ended(pid, Exit::Code(first));
            return runtime.resume(frame);
        }
        call::LOG => {
            let mut text = [0; LOG_BYTES as usize];
            let text = &mut text[..second.min(LOG_BYTES) as usize];
            if user_copy(root, first, text, false) {
                // Sin caracteres de control: no puede fingir líneas del kernel.
                let _ = write!(Serial, "NANO process.log pid={pid} name={name} ");
                for &byte in text.iter() {
                    let shown = if (0x20..0x7F).contains(&byte) {
                        char::from(byte)
                    } else {
                        '?'
                    };
                    let _ = Serial.write_char(shown);
                }
                let _ = Serial.write_char('\n');
                0
            } else {
                error::BAD_ADDRESS
            }
        }
        call::YIELD => {
            frame.rax = 0;
            runtime.save(frame);
            return runtime.resume(frame);
        }
        call::SEND => {
            let mut data = [0; MESSAGE_BYTES];
            if third > MESSAGE_BYTES as u64 {
                error::TOO_BIG
            } else if third != 0 && !user_copy(root, second, &mut data[..third as usize], false) {
                error::BAD_ADDRESS
            } else {
                let to = usize::try_from(first).unwrap_or(0);
                let from = &runtime.processes[pid - 1].name;
                // Un destino que no existe sigue siendo NoProcess.
                let target = to.checked_sub(1).and_then(|i| runtime.processes.get(i));
                if to != pid && target.is_some_and(|p| !security::may_send(from, &p.name)) {
                    let _ = writeln!(
                        Serial,
                        "NANO security.denied pid={pid} name={from} send={to}"
                    );
                    record(Kind::SendDenied, pid, to as u64);
                    frame.rax = error::DENIED;
                    return;
                }
                match runtime.scheduler.send(pid, to, &data[..third as usize]) {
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
            if !user_copy(root, first, &mut current, false)
                || !user_copy(root, first, &mut current, true)
            {
                error::BAD_ADDRESS
            } else if let Some(mut message) = runtime.scheduler.receive(pid) {
                user_copy(root, first, &mut message.data[..message.length], true);
                ((message.from as u64) << 32) | message.length as u64
            } else {
                // Al despertar repetirá la instrucción `int 0x30` (2 bytes).
                frame.rip -= 2;
                runtime.save(frame);
                return runtime.resume(frame);
            }
        }
        call::SEC_EVENT => {
            if let Some((event, next)) = audit::LOG.next_alert(runtime.watched) {
                let text = alloc::format!("alert {event}");
                let length = text.len().min(second.min(LOG_BYTES) as usize);
                if user_copy(root, first, &mut text.into_bytes()[..length], true) {
                    runtime.watched = next;
                    runtime.scheduler.refill(pid);
                    length as u64
                } else {
                    error::BAD_ADDRESS
                }
            } else {
                runtime.watcher = Some(pid);
                runtime.scheduler.block(pid);
                frame.rip -= 2;
                runtime.save(frame);
                return runtime.resume(frame);
            }
        }
        call::SEC_PROBE => {
            if let Some((event, next)) = audit::LOG.next(runtime.detected, is_probe) {
                let mut probe = [0; 16];
                probe[..4].copy_from_slice(&(event.value as u32).to_le_bytes());
                probe[4..6].copy_from_slice(&((event.value >> 32) as u16).to_le_bytes());
                probe[8..].copy_from_slice(&event.at.to_le_bytes());
                if second >= 16 && user_copy(root, first, &mut probe, true) {
                    runtime.detected = next;
                    runtime.scheduler.refill(pid);
                    16
                } else {
                    error::BAD_ADDRESS
                }
            } else {
                runtime.detector = Some(pid);
                runtime.scheduler.block(pid);
                frame.rip -= 2;
                runtime.save(frame);
                return runtime.resume(frame);
            }
        }
        call::SEC_BLOCK => {
            let ip = (first as u32).to_be_bytes();
            match runtime.net.as_mut().map(|net| net.block(ip, second)) {
                Some(true) => 0,
                Some(false) => error::DENIED,
                None => error::NO_NETWORK,
            }
        }
        call::NET_RECEIVE => {
            if runtime.net.is_none() || runtime.listener.is_some_and(|owner| owner != pid) {
                error::NO_NETWORK
            } else {
                // Se valida el búfer antes de quedarse la petición.
                let mut buffer = [0; REQUEST_BYTES];
                let buffer = &mut buffer[..second.min(REQUEST_BYTES as u64) as usize];
                if !user_copy(root, first, buffer, false) || !user_copy(root, first, buffer, true) {
                    error::BAD_ADDRESS
                } else {
                    // Pedir la red es declarar que se atiende el puerto.
                    if let Some(net) = &mut runtime.net {
                        net.listen();
                    }
                    if runtime.listener.replace(pid).is_none() {
                        let _ = writeln!(Serial, "NANO net.listening port={PORT} pid={pid}");
                    }
                    runtime.poll();
                    crate::power::check_button();
                    crate::power::watch(true);
                    #[cfg(feature = "selftest-hang")]
                    if timer::ticks() > 500 {
                        // Colgado sin interrupciones: debe actuar el watchdog.
                        loop {
                            core::hint::spin_loop();
                        }
                    }
                    let request = runtime.net.as_mut().and_then(|net| net.take());
                    if let Some(request) = request {
                        let length = request.len().min(buffer.len());
                        buffer[..length].copy_from_slice(&request[..length]);
                        user_copy(root, first, &mut buffer[..length], true);
                        runtime.scheduler.refill(pid);
                        length as u64
                    } else {
                        runtime.scheduler.block(pid);
                        frame.rip -= 2;
                        runtime.save(frame);
                        return runtime.resume(frame);
                    }
                }
            }
        }
        call::NET_REPLY => {
            let mut response = [0; RESPONSE_BYTES];
            match &mut runtime.net {
                Some(net) if runtime.listener == Some(pid) => {
                    if second > RESPONSE_BYTES as u64 {
                        error::TOO_BIG
                    } else if !user_copy(root, first, &mut response[..second as usize], false) {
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
        call::NET_FILE => {
            let mut head = [0; 256];
            let length = second.min(head.len() as u64) as usize;
            // La ruta acaba en cero: se copia byte a byte hasta él.
            let mut path = [0; nano_abi::web::PATH + 1];
            let mut end = 0;
            let mut readable = true;
            while readable && end < path.len() {
                readable = user_copy(root, third + end as u64, &mut path[end..=end], false);
                if !readable || path[end] == 0 {
                    break;
                }
                end += 1;
            }
            if !readable || !user_copy(root, first, &mut head[..length], false) {
                error::BAD_ADDRESS
            } else if runtime.listener != Some(pid) {
                error::NO_NETWORK
            } else {
                let found = core::str::from_utf8(&path[..end])
                    .ok()
                    .and_then(|path| web::open(&mut runtime.files, path));
                match (found, &mut runtime.net) {
                    (Some((full, size)), Some(net)) => match net.reply_open(&head[..length]) {
                        Some(id) => {
                            runtime.transfers.push((id, full, 0, size));
                            size
                        }
                        None => error::NOT_CONNECTED,
                    },
                    (None, _) => error::NOT_FOUND,
                    (_, None) => error::NO_NETWORK,
                }
            }
        }
        call::DISPLAY_OPEN => {
            let mut info = [0; 16];
            // Se valida el búfer antes de quedarse la pantalla.
            if !user_copy(root, first, &mut info, false) || !user_copy(root, first, &mut info, true)
            {
                error::BAD_ADDRESS
            } else if let Some(d) = runtime.open_display(pid) {
                let values = [d.width, d.height, d.stride, u32::from(d.bgr)];
                for (out, value) in info.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                    *out = value.to_le_bytes();
                }
                user_copy(root, first, &mut info, true);
                DISPLAY_BASE
            } else {
                error::NO_DISPLAY
            }
        }
        call::CLOCK => timer::ticks() * 10,
        call::SLEEP if application => {
            let now = timer::ticks();
            let until = *runtime.sleep.get_or_insert(now + first.div_ceil(10));
            if now >= until {
                runtime.sleep = None;
                0
            } else {
                runtime.scheduler.block(pid);
                frame.rip -= 2;
                runtime.save(frame);
                return runtime.resume(frame);
            }
        }
        number @ (call::INPUT_WAIT | call::INPUT_POLL) => {
            if runtime.viewer != Some(pid) {
                error::NO_DISPLAY
            } else {
                runtime.poll();
                // Ctrl+C la acaba de parar.
                if runtime.scheduler.state(pid) == Some(State::Finished) {
                    return runtime.resume(frame);
                }
                if let Some(event) = runtime.events.pop() {
                    runtime.scheduler.refill(pid);
                    pack(event)
                } else if number == call::INPUT_POLL {
                    0
                } else {
                    runtime.scheduler.block(pid);
                    frame.rip -= 2;
                    runtime.save(frame);
                    return runtime.resume(frame);
                }
            }
        }
        call::COMMAND => {
            let mut line = alloc::vec![0; nano_abi::LINE_BYTES];
            let length = second.min(line.len() as u64) as usize;
            let mut answer = [0; OUTPUT_BYTES];
            if runtime.viewer != Some(pid) {
                error::NO_DISPLAY
            } else if !user_copy(root, first, &mut line[..length], false)
                || !user_copy(root, third, &mut answer, false)
                || !user_copy(root, third, &mut answer, true)
            {
                error::BAD_ADDRESS
            } else {
                answer = [0; OUTPUT_BYTES];
                let mut out = Output {
                    buffer: &mut answer,
                    length: 0,
                };
                // Al repetirse la llamada, la aplicación sigue o ya acabó.
                let waiting = runtime.job.as_ref().filter(|job| job.caller == Some(pid));
                let mut wait = false;
                if let Some(job) = waiting {
                    wait = job.status.is_none();
                    if !wait && let Some(job) = runtime.reap() {
                        let _ = out.write_str(core::str::from_utf8(&job.output).unwrap_or("?"));
                        job.report(&mut out);
                    }
                } else {
                    match shell::parse(&line[..length], &mut out) {
                        Some(Command::Run(run)) => {
                            wait = runtime.start(run.bytes(), Some(pid), &mut out);
                        }
                        Some(command) => runtime.execute(command, &mut out),
                        None => {}
                    }
                }
                if wait {
                    runtime.scheduler.block(pid);
                    frame.rip -= 2;
                    runtime.save(frame);
                    return runtime.resume(frame);
                }
                let written = out.length;
                user_copy(root, third, &mut answer[..written], true);
                written as u64
            }
        }
        call::MODEL_OPEN => {
            let mut length = [0; 8];
            // Se valida el búfer antes de reservar nada.
            if !user_copy(root, first, &mut length, false)
                || !user_copy(root, first, &mut length, true)
            {
                error::BAD_ADDRESS
            } else if let Some(bytes) = runtime.open_model(pid) {
                length = (bytes as u64).to_le_bytes();
                user_copy(root, first, &mut length, true);
                MODEL_BASE
            } else {
                error::NO_MODEL
            }
        }
        _ => error::NO_SUCH_CALL,
    };
}
