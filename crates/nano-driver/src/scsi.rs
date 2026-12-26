//! Discos SCSI de bloques de 512 bytes. Cada adaptador solo sabe enviar una
//! orden y esperar; lo demás es común.

use crate::disk::{self, Kernel, SECTOR, Sectors};
use crate::virtio::Bus;
use crate::{FAILED, Host, OK};

/// Destinos que se exploran en cada adaptador.
const TARGETS: u8 = 8;
const PAGE: usize = 4096;

pub trait Adapter {
    /// Ejecuta `cdb` en el LUN 0 de `target`. `data` es la dirección física de
    /// un marco de `length` bytes útiles. `Some` solo si termina sin error.
    fn execute(
        &mut self,
        target: u8,
        cdb: &[u8],
        data: u64,
        length: u32,
        write: bool,
    ) -> Option<()>;
}

struct Disk<A> {
    adapter: *mut A,
    target: u8,
    data: u64,
    sectors: u64,
}

impl<A: Adapter> Disk<A> {
    fn run(&mut self, cdb: &[u8], length: usize, write: bool) -> Option<()> {
        // SAFETY: el adaptador vive en su marco y el kernel hace una petición
        // cada vez, así que no hay dos referencias a la vez.
        let adapter = unsafe { &mut *self.adapter };
        adapter.execute(self.target, cdb, self.data, length as u32, write)
    }

    fn reply(&mut self) -> &mut [u8] {
        // SAFETY: marco de datos propio; el dispositivo no lo usa entre órdenes.
        unsafe { core::slice::from_raw_parts_mut(self.data as *mut u8, PAGE) }
    }

    /// Sectores, si hay un disco de 512 bytes por bloque.
    fn capacity(&mut self) -> Option<u64> {
        // TEST UNIT READY: el primero suele avisar del reinicio. No se exige:
        // hay controladoras que rechazan las órdenes sin datos.
        let _ = (0..3).find_map(|_| self.run(&[0; 6], 0, false));
        self.reply()[..32].fill(0);
        // READ CAPACITY (10).
        self.run(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, false)?;
        let short = u32::from_be_bytes(*self.reply().first_chunk()?);
        let (last, block) = if short == u32::MAX {
            let mut cdb = [0; 16];
            // SERVICE ACTION IN: READ CAPACITY (16).
            cdb[0] = 0x9E;
            cdb[1] = 0x10;
            cdb[13] = 32;
            self.run(&cdb, 32, false)?;
            let reply = self.reply();
            (
                u64::from_be_bytes(*reply.first_chunk()?),
                u32::from_be_bytes(*reply[8..].first_chunk()?),
            )
        } else {
            (
                u64::from(short),
                u32::from_be_bytes(*self.reply()[4..].first_chunk()?),
            )
        };
        (block == SECTOR as u32).then(|| last.checked_add(1))?
    }
}

impl<A: Adapter> Sectors for Disk<A> {
    const CHUNK: usize = PAGE;

    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn buffer(&mut self) -> &mut [u8] {
        self.reply()
    }

    fn transfer(&mut self, write: bool, sector: u64, length: usize) -> Option<()> {
        // READ (16) y WRITE (16).
        let mut cdb = [0; 16];
        cdb[0] = if write { 0x8A } else { 0x88 };
        cdb[2..10].copy_from_slice(&sector.to_be_bytes());
        cdb[10..14].copy_from_slice(&((length / SECTOR) as u32).to_be_bytes());
        self.run(&cdb, length, write)?;
        if write {
            // SYNCHRONIZE CACHE. Hay controladoras que la rechazan.
            let _ = self.run(&[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0, false);
        }
        Some(())
    }
}

/// Entrega al kernel los discos que cuelgan de `adapter`.
pub fn attach<A: Adapter>(host: &Host, adapter: A) -> u32 {
    const { assert!(size_of::<A>() <= PAGE && align_of::<A>() <= PAGE) };
    let mut kernel = Kernel(host);
    let Some(state) = kernel.page() else {
        return FAILED;
    };
    let state = state as *mut A;
    // SAFETY: marco propio, alineado y con sitio; vive lo que el sistema.
    unsafe { state.write(adapter) };
    // El marco de datos de un destino vacío se aprovecha para el siguiente.
    let mut spare = None;
    for target in 0..TARGETS {
        let Some(data) = spare.take().or_else(|| kernel.page()) else {
            return FAILED;
        };
        let mut found = Disk {
            adapter: state,
            target,
            data,
            sectors: 0,
        };
        match found.capacity() {
            Some(sectors) => {
                found.sectors = sectors;
                if disk::add(host, found).is_none() {
                    return FAILED;
                }
            }
            None => spare = Some(data),
        }
    }
    OK
}
