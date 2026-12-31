//! Lo que el servidor web puede leer: solo archivos de la carpeta `www` del
//! volumen del sistema.

use crate::files::Files;
use alloc::{format, string::String, vec::Vec};

/// La ruta completa y el tamaño del archivo `path` de la carpeta web; vacía es
/// `index.html`. `None` si no existe o no se permite.
pub fn open(files: &mut Files, path: &str) -> Option<(String, u64)> {
    // Se vuelve a comprobar: el kernel no se fía del servicio.
    if !nano_abi::web::safe(path) {
        return None;
    }
    let volume = (0..files.volume_count()).find(|&n| files.holds_system(n))?;
    let name = if path.is_empty() { "index.html" } else { path };
    let full = format!("/{volume}/www/{name}");
    let (directory, size) = files.as_root(|files| files.stat(&full).ok())?;
    (!directory).then_some((full, size))
}

/// Hasta `length` bytes del archivo que dio [`open`], desde `offset`.
pub fn read(files: &mut Files, full: &str, offset: u64, length: usize) -> Option<Vec<u8>> {
    files.as_root(|files| files.part(full, offset, length).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_web_folder_is_served() {
        let mut disk = crate::fat32::tests::Ram(alloc::vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(alloc::vec![alloc::boxed::Box::new(disk)]);
        assert!(open(&mut files, "").is_none());
        files.mkdir("/0/www").unwrap();
        files.save("/0/www/index.html", b"hola").unwrap();
        files.save("/0/secret", b"x").unwrap();
        let (full, size) = open(&mut files, "").unwrap();
        assert_eq!(size, 4);
        assert_eq!(read(&mut files, &full, 1, 2), Some(b"ol".to_vec()));
        assert!(open(&mut files, "secret").is_none());
    }
}
