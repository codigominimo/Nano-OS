//! Lo que el sistema y las herramientas de desarrollo tienen que entender igual:
//! el ELF de una aplicación y el paquete `.nano`.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod apkg;
pub mod elf;
pub mod exec;
