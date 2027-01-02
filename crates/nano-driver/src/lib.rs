//! Interfaz entre el kernel y los controladores cargables, con tipos `repr(C)`
//! y versión propia, y el transporte virtio que comparten.
//!
//! Un controlador es un PE reubicable cuyo punto de entrada es una [`Entry`].
//! Corre en el kernel: un fallo suyo detiene el sistema.
#![no_std]

extern crate alloc;

pub mod card;
pub mod disk;
pub mod firmware;
pub mod intel;
pub mod irq;
pub mod nic;
pub mod realtek;
pub mod scsi;
pub mod sleep;
pub mod stops;
pub mod virtio;
pub mod virtio_blk;
pub mod virtio_gpu;
pub mod virtio_input;
pub mod virtio_net;
pub mod vmxnet3;
pub mod xhci;

use core::ffi::c_void;

/// Cambia cuando [`Host`], [`PciDevice`] o [`Block`] dejan de ser compatibles.
pub const VERSION: u32 = 6;

/// `bus` de un [`PciDevice`] que en realidad es un disco USB.
pub const USB_BUS: u8 = 0xFF;
/// «Bus» de los dispositivos que solo declara ACPI.
pub const ACPI_BUS: u8 = 0xFE;
/// «Bus» de los discos que hay detrás de Intel VMD.
pub const VMD_BUS: u8 = 0xFD;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub class: u8,
    pub subclass: u8,
    pub interface: u8,
    pub vendor: u16,
    pub id: u16,
}

/// Lo que el kernel presta. Solo es válido durante la llamada de entrada.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Watchdog {
    pub state: u64,
    /// Con `true` lo alimenta, armándolo si no lo estaba; con `false` lo para.
    pub feed: extern "C" fn(state: u64, run: bool),
}

#[repr(C)]
pub struct Host {
    pub version: u32,
    pub context: *mut c_void,
    pub tsc_khz: u64,
    pub config_read: extern "C" fn(*mut c_void, u8, u8, u8, u8) -> u32,
    pub config_write: extern "C" fn(*mut c_void, u8, u8, u8, u8, u32),
    /// Mapea registros de un dispositivo sobre sí mismos.
    pub map_mmio: extern "C" fn(*mut c_void, u64, u64) -> bool,
    /// Un marco mapeado sobre sí mismo; 0 si no queda.
    pub page: extern "C" fn(*mut c_void) -> u64,
    /// Entrega un disco; un dispositivo puede tener varios.
    pub disk: extern "C" fn(*mut c_void, *const Block),
    /// Ofrece un watchdog al kernel.
    pub watchdog: extern "C" fn(*mut c_void, *const Watchdog),
    /// Transferencia masiva del disco USB `device`, de o hacia una dirección
    /// física dentro de una página. Sigue siendo válida tras la entrada.
    pub usb_bulk: extern "C" fn(u8, bool, u64, u32) -> bool,
    /// Pide que se llame a la función con ese estado antes de apagar o
    /// reiniciar, todavía con el dispositivo pudiendo usar la memoria.
    pub on_stop: extern "C" fn(*mut c_void, u64, stops::Stop) -> bool,
    /// Entrega una tarjeta de red.
    pub net: extern "C" fn(*mut c_void, *const nic::NetCard),
    /// Registra quién atiende las interrupciones del dispositivo que se le
    /// ofrece; ver [`irq`].
    pub on_interrupt: extern "C" fn(*mut c_void, u64, irq::Handler) -> bool,
    /// Duerme hasta la siguiente interrupción, como mucho un tic, y la atiende.
    /// Antes de que el temporizador esté en marcha vuelve enseguida. Se puede
    /// guardar y llamar después de la entrada.
    pub wait: extern "C" fn(),
    /// Pide firmware por su nombre; ver [`firmware`].
    pub firmware: unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut usize) -> *const u8,
}

/// Un disco por sectores de 512 bytes.
#[repr(C)]
pub struct Block {
    pub context: *mut c_void,
    pub sectors: u64,
    pub read: Option<extern "C" fn(*mut c_void, u64, *mut u8, usize) -> bool>,
    pub write: Option<extern "C" fn(*mut c_void, u64, *const u8, usize) -> bool>,
}

/// El controlador se queda con el dispositivo y ya entregó sus discos.
pub const OK: u32 = 0;
/// No es un dispositivo suyo.
pub const NOT_MINE: u32 = 1;
pub const FAILED: u32 = 2;

pub type Entry = unsafe extern "C" fn(*const Host, *const PciDevice) -> u32;
