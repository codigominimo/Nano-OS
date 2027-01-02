//! Pantalla y entrada de las máquinas `virt`: `virtio-gpu` y `virtio-input`,
//! enlazados. La consola copia en pantalla lo que sale por el puerto serie.

use crate::devices::Platform;
use crate::{Exclusive, arch, println};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;
use nano_abi::input::Event;
use nano_driver::virtio_gpu::Gpu;
use nano_driver::virtio_input::Device;
use nano_gui::term::{self, Cell, Term};
use nano_kernel::input::Queue;
use nano_kernel::paging39::PAGE;
use nano_kernel::pci;

#[derive(Clone, Copy)]
pub struct Display {
    pub base: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

struct State {
    gpu: Option<(Gpu, Display)>,
    /// La consola, mientras ningún programa tenga la pantalla.
    term: Option<Term<Vec<Cell>>>,
    inputs: Vec<Device>,
    events: Option<Queue>,
    /// Hay algo dibujado sin enseñar.
    dirty: bool,
    /// Contador del último envío a la pantalla.
    shown: u64,
}

static STATE: Exclusive<State> = Exclusive(UnsafeCell::new(State {
    gpu: None,
    term: None,
    inputs: Vec::new(),
    events: None,
    dirty: false,
    shown: 0,
}));

/// # Safety
/// El resultado no puede seguir vivo al volver a llamar.
unsafe fn state<'a>() -> &'a mut State {
    // SAFETY: un solo procesador y el kernel no se interrumpe a sí mismo.
    unsafe { &mut *STATE.0.get() }
}

/// Enciende la pantalla de `device`, con la consola en ella.
pub fn open_display(platform: &mut Platform, device: pci::Device) -> Result<(), &'static str> {
    let mut gpu = Gpu::open(platform, device)?;
    let (width, height, bytes) = (gpu.width, gpu.height, gpu.bytes());
    let base = platform
        .frames
        .alloc_contiguous(bytes.div_ceil(PAGE as u32) as usize)
        .ok_or("out of memory for the screen")?;
    // SAFETY: marcos recién reservados y mapeados en identidad.
    unsafe { core::ptr::write_bytes(base as *mut u8, 0, bytes as usize) };
    gpu.attach(base)?;
    println!("NANO screen=virtio-gpu {width}x{height}");
    let display = Display {
        base,
        width,
        height,
        stride: width,
    };
    // SAFETY: nadie más usa el estado ahora.
    let state = unsafe { state() };
    state.gpu = Some((gpu, display));
    mirror();
    Ok(())
}

pub fn open_input(platform: &mut Platform, device: pci::Device) -> Result<(), &'static str> {
    let device = Device::open(platform, device)?;
    // SAFETY: como en `open_display`.
    unsafe { state() }.inputs.push(device);
    println!("NANO module.virtio-input=active");
    Ok(())
}

pub fn display() -> Option<Display> {
    // SAFETY: como en `open_display`.
    unsafe { state() }.gpu.as_ref().map(|(_, display)| *display)
}

/// Pinta en la memoria de la pantalla.
fn painter(display: Display) -> impl FnMut(u32, u32, u32) {
    move |x, y, color| {
        let at = (u64::from(y) * u64::from(display.stride) + u64::from(x)) * 4;
        // SAFETY: el terminal no pasa de sus medidas; la memoria se reservó
        // para siempre.
        unsafe { ((display.base + at) as *mut u32).write_volatile(color) };
    }
}

/// Vuelve a poner la consola en pantalla.
pub fn mirror() {
    // SAFETY: como en `open_display`.
    let state = unsafe { state() };
    if let Some((_, d)) = &state.gpu {
        let kept = alloc::vec![Cell::default(); term::cells(d.width, d.height)];
        state.term = Some(Term::new(d.width, d.height, kept, &mut painter(*d)));
        state.dirty = true;
    }
}

/// La pantalla pasa a un programa.
pub fn unmirror() {
    // SAFETY: como en `open_display`.
    unsafe { state() }.term = None;
}

/// Copia en la consola de pantalla lo que sale por el puerto serie.
pub fn echo(text: &str) {
    // SAFETY: como en `open_display`; el dibujo no escribe por el puerto serie.
    let state = unsafe { state() };
    if let (Some(term), Some((_, display))) = (&mut state.term, &state.gpu) {
        let mut paint = painter(*display);
        term.hide_cursor(&mut paint);
        for byte in text.bytes() {
            term.put(byte, &mut paint);
        }
        term.show_cursor(&mut paint);
        state.dirty = true;
    }
}

/// Recoge la entrada y lleva a la pantalla lo dibujado. Con `always`, lo que
/// haya dibujado un programa: como mucho unas 30 veces por segundo.
pub fn poll(frequency: u64, always: bool) {
    // SAFETY: como en `open_display`.
    let state = unsafe { state() };
    for device in &mut state.inputs {
        device.poll(&mut |event| state.events.get_or_insert_default().push(event));
    }
    nano_driver::xhci::poll(|event| state.events.get_or_insert_default().push(event));
    crate::keypad::poll(frequency, |event| {
        state.events.get_or_insert_default().push(event);
    });
    if (state.dirty || always) && arch::counter().wrapping_sub(state.shown) >= frequency / 30 {
        present_now(state);
    }
}

fn present_now(state: &mut State) {
    state.shown = arch::counter();
    state.dirty = false;
    // Un dispositivo que deja de responder no frena al resto.
    if let Some((gpu, _)) = &mut state.gpu
        && gpu.present().is_err()
    {
        (state.gpu, state.term) = (None, None);
    }
}

/// Enseña ya lo dibujado.
pub fn flush() {
    // SAFETY: como en `open_display`.
    let state = unsafe { state() };
    if state.dirty {
        present_now(state);
    }
}

/// El siguiente suceso del teclado o el ratón.
pub fn event() -> Option<Event> {
    // SAFETY: como en `open_display`.
    unsafe { state() }.events.as_mut()?.pop()
}

pub fn has_events() -> bool {
    // SAFETY: como en `open_display`.
    unsafe { state() }
        .events
        .as_ref()
        .is_some_and(|q| !q.is_empty())
}

/// Lo tecleado en el puerto serie o en el teclado, sin esperar.
pub fn key() -> Option<u8> {
    if let Some(byte) = arch::get() {
        return Some(byte);
    }
    flush();
    poll(1, false);
    loop {
        match event()? {
            Event::Key(key) => return Some(key),
            _ => continue,
        }
    }
}
