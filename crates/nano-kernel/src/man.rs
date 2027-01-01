//! Las páginas de `man`: qué hace cada orden de [`crate::shell::COMMANDS`].

use crate::shell::COMMANDS;
use alloc::{format, string::String};
use nano_abi::tr;

fn about(name: &str) -> Option<&'static str> {
    Some(match name {
        "adduser" => tr!("Create a user.", "Crea un usuario."),
        "ausearch" => tr!(
            "Show the security log. -v verifies it, -r restarts it.",
            "Muestra el registro de seguridad. -v lo comprueba, -r lo reinicia."
        ),
        "cat" => tr!(
            "Print files, one after another.",
            "Muestra archivos, uno tras otro."
        ),
        "cd" => tr!(
            "Change folder; alone, go home.",
            "Cambia de carpeta; sola, va a la tuya."
        ),
        "chmod" => tr!(
            "Change permissions, as 640 or u+x. -R for folders.",
            "Cambia permisos, como 640 o u+x. -R para carpetas."
        ),
        "chown" => tr!(
            "Change the owner. -R for folders.",
            "Cambia el dueño. -R para carpetas."
        ),
        "clear" => tr!("Clear the screen.", "Limpia la pantalla."),
        "cp" => tr!("Copy. -r copies folders.", "Copia. -r copia carpetas."),
        "date" => tr!("Show the date and time.", "Muestra la fecha y la hora."),
        "deluser" => tr!("Delete a user.", "Borra un usuario."),
        "df" => tr!(
            "List the volumes and their size.",
            "Lista los volúmenes y su tamaño."
        ),
        "diff" => tr!(
            "Compare two files line by line. -u shows context, -q only whether\nthey differ; - is the pipe. Status 1 if they differ.",
            "Compara dos archivos línea a línea. -u enseña el contexto, -q solo si\nson distintos; - es la tubería. Acaba con 1 si difieren."
        ),
        "dmesg" => tr!(
            "Show the system messages.",
            "Muestra los mensajes del sistema."
        ),
        "du" => tr!(
            "Space used, in KiB. -s only the total.",
            "Lo que ocupa, en KiB. -s solo el total."
        ),
        "echo" => tr!("Print its arguments.", "Escribe sus argumentos."),
        "edit" => tr!(
            "Edit a text file on screen.",
            "Edita un archivo de texto en pantalla."
        ),
        "exit" | "logout" => tr!("Leave the session.", "Sale de la sesión."),
        "setup-nano" => tr!(
            "Install Nano OS on a disk, from the live session.",
            "Instala Nano OS en un disco, desde la sesión live."
        ),
        "find" => tr!(
            "List a folder and what it holds. -name takes * and ?.",
            "Lista una carpeta y lo que contiene. -name admite * y ?."
        ),
        "free" => tr!("Show the memory.", "Muestra la memoria."),
        "grep" => tr!(
            "Lines that contain a text. -i ignores case, -v those without it,\n-n numbers them, -c counts them.",
            "Las líneas que contienen un texto. -i sin distinguir mayúsculas,\n-v las que no, -n las numera, -c las cuenta."
        ),
        "head" => tr!(
            "The first lines, 10 by default.",
            "Las primeras líneas, 10 si no se dice."
        ),
        "help" => tr!(
            "List the commands or show the usage of one.",
            "Lista las órdenes o el uso de una."
        ),
        "hexdump" => tr!(
            "Show bytes in hexadecimal.",
            "Muestra los bytes en hexadecimal."
        ),
        "history" => tr!("The lines typed before.", "Las líneas escritas antes."),
        "id" => tr!("Your user and role.", "Tu usuario y su papel."),
        "ip" => tr!("Show the network address.", "Muestra la dirección de red."),
        "less" => tr!("Read page by page; q leaves.", "Lee por páginas; q sale."),
        "ls" => tr!(
            "List files. -l details, -a hidden ones.",
            "Lista archivos. -l detalles, -a los ocultos."
        ),
        "lsblk" => tr!("List the volumes.", "Lista los volúmenes."),
        "lshw" => tr!(
            "List the hardware. -v with detail.",
            "Lista el equipo. -v con detalle."
        ),
        "lsmod" => tr!(
            "List the active drivers.",
            "Lista los controladores activos."
        ),
        "lspci" => tr!("List the PCI devices.", "Lista los dispositivos PCI."),
        "lsusb" => tr!("List the USB devices.", "Lista los dispositivos USB."),
        "mkdir" => tr!(
            "Create folders. -p also the parents.",
            "Crea carpetas. -p también las de encima."
        ),
        "mv" => tr!("Move or rename.", "Mueve o cambia de nombre."),
        "nslookup" => tr!("The address of a host name.", "La dirección de un nombre."),
        "passwd" => tr!("Change a password.", "Cambia una contraseña."),
        "vault" => tr!("Keep secrets encrypted.", "Guarda secretos cifrados."),
        "ping" => tr!(
            "Check that a host answers. -c how many times; Ctrl+C stops.",
            "Comprueba que un equipo responde. -c cuántas veces; Ctrl+C corta."
        ),
        "nano" => tr!(
            "Install and run applications.",
            "Instala y ejecuta aplicaciones."
        ),
        "poweroff" => tr!("Turn the machine off.", "Apaga el equipo."),
        "ps" => tr!(
            "List the services running.",
            "Lista los servicios en marcha."
        ),
        "pwd" => tr!("Print the current folder.", "Dice la carpeta actual."),
        "reboot" => tr!("Restart the machine.", "Reinicia el equipo."),
        "rm" => tr!(
            "Delete. -r folders and what they hold, -f without complaint.",
            "Borra. -r carpetas con lo que tengan, -f sin quejarse."
        ),
        "rmdir" => tr!("Delete empty folders.", "Borra carpetas vacías."),
        "rmmod" => tr!("Remove a driver.", "Retira un controlador."),
        "sha256sum" => tr!("The SHA-256 of files.", "El SHA-256 de archivos."),
        "loadkeys" => tr!(
            "Change the keyboard layout.",
            "Cambia la distribución del teclado."
        ),
        "kill" => tr!(
            "Stop a service by its number.",
            "Para un servicio por su número."
        ),
        "systemctl" => tr!(
            "See and control services.",
            "Mira y gobierna los servicios."
        ),
        "sh" => tr!(
            "Run a script; $1, $2… are its arguments.",
            "Ejecuta un script; $1, $2… son sus argumentos."
        ),
        "sort" => tr!(
            "Sort lines. -r reversed, -n by number, -u without repeats,\n-f ignoring case.",
            "Ordena líneas. -r al revés, -n por número, -u sin repetidas,\n-f sin distinguir mayúsculas."
        ),
        "stat" => tr!("Size and type of a file.", "Tamaño y tipo de un archivo."),
        "su" => tr!("Change user.", "Cambia de usuario."),
        "tail" => tr!(
            "The last lines, 10 by default.",
            "Las últimas líneas, 10 si no se dice."
        ),
        "tar" => tr!(
            "Pack files into one (-c), unpack (-x) or list (-t), in the ustar\nformat, without compression. -C picks the folder, -v names them.",
            "Junta archivos en uno (-c), los saca (-x) o los lista (-t), en formato\nustar, sin compresión. -C elige la carpeta, -v los nombra."
        ),
        "touch" => tr!("Create empty files.", "Crea archivos vacíos."),
        "uname" => tr!("Name the system.", "Dice qué sistema es."),
        "uptime" => tr!("How long it has been on.", "Cuánto lleva encendido."),
        "uniq" => tr!(
            "Join repeated neighbouring lines. -c counts them, -d only the\nrepeated ones, -u only the single ones, -i ignores case.",
            "Junta las líneas iguales seguidas. -c las cuenta, -d solo las\nrepetidas, -u solo las únicas, -i sin distinguir mayúsculas."
        ),
        "man" => tr!("Explain a command.", "Explica una orden."),
        "wc" => tr!(
            "Count lines, words and bytes.",
            "Cuenta líneas, palabras y bytes."
        ),
        "whoami" => tr!("Your user name.", "Tu nombre de usuario."),
        "wget" => tr!("Download over HTTP.", "Descarga por HTTP."),
        _ => return None,
    })
}

pub(crate) fn page(name: &str) -> Option<String> {
    let usage = COMMANDS.iter().find(|c| c.0 == name)?.1;
    let text = about(name)?;
    let (synopsis, description) = (
        tr!("SYNOPSIS", "SINOPSIS"),
        tr!("DESCRIPTION", "DESCRIPCIÓN"),
    );
    let text = text.replace('\n', "\n    ");
    Some(format!(
        "{synopsis}\n    {usage}\n{description}\n    {text}\n"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_command_has_a_page() {
        for (name, _) in crate::shell::COMMANDS {
            assert!(super::page(name).is_some(), "{name}");
        }
    }
}
