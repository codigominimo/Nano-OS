//! security-audit: los eventos de seguridad, en memoria. Ocupa un tamaño fijo y
//! anotar nunca reserva memoria ni espera.
//!
//! Lo repetido seguido se cuenta en una sola entrada; al llenarse se pierden
//! las más antiguas y se dice cuántas.

use crate::files::Files;
use alloc::{format, string::String};
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering::SeqCst};
use nano_abi::tr;
use sha2::{Digest, Sha256};

/// Entradas que caben (32 bytes cada una).
pub const CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Un servicio pidió una llamada que no declara; `value` es la llamada.
    ServiceDenied = 1,
    /// Un servicio escribió a quien no debe; `value` es el destino.
    SendDenied = 2,
    /// Una aplicación pidió algo sin permiso; `value` es la llamada.
    AppDenied = 3,
    /// Contraseña equivocada en `login`.
    LoginFailed = 4,
    /// Contraseña equivocada en `su`.
    SuFailed = 5,
    /// Los permisos de un archivo o carpeta no lo dejan.
    FileDenied = 6,
    /// Intento de contraseña durante la espera; `value` son los segundos.
    LoginBlocked = 7,
    /// Conexión a un puerto que nadie ha declarado; `value` es el origen.
    PortBlocked = 8,
    /// Demasiadas conexiones desde un origen.
    RateLimited = 9,
    /// Conexión lenta cortada para atender a otra.
    SlowDropped = 10,
    /// Aplicación sin firma válida.
    Unsigned = 11,
    /// Una aplicación cambió en el disco mientras se ejecutaba.
    Altered = 12,
    /// El registro en disco no coincide con el ancla.
    LogCut = 13,
    /// Alguien dio por bueno el registro actual.
    AnchorReset = 14,
    /// Una aplicación quiso pasar de su cuota; `value` son bytes o segundos.
    Quota = 15,
    /// Un origen que se deja de atender un tiempo; `value` es su dirección.
    SourceBlocked = 16,
    /// Contraseña equivocada al abrir un almacén de secretos.
    VaultFailed = 17,
}

impl Kind {
    fn from(code: u64) -> Option<Kind> {
        [
            Kind::ServiceDenied,
            Kind::SendDenied,
            Kind::AppDenied,
            Kind::LoginFailed,
            Kind::SuFailed,
            Kind::FileDenied,
            Kind::LoginBlocked,
            Kind::PortBlocked,
            Kind::RateLimited,
            Kind::SlowDropped,
            Kind::Unsigned,
            Kind::Altered,
            Kind::LogCut,
            Kind::AnchorReset,
            Kind::Quota,
            Kind::SourceBlocked,
            Kind::VaultFailed,
        ]
        .into_iter()
        .find(|&kind| kind as u64 == code)
    }

    fn name(self) -> &'static str {
        match self {
            Kind::ServiceDenied => "service-denied",
            Kind::SendDenied => "send-denied",
            Kind::AppDenied => "app-denied",
            Kind::LoginFailed => "login-failed",
            Kind::SuFailed => "su-failed",
            Kind::FileDenied => "file-denied",
            Kind::LoginBlocked => "login-blocked",
            Kind::PortBlocked => "port-blocked",
            Kind::RateLimited => "rate-limited",
            Kind::SlowDropped => "slow-dropped",
            Kind::Unsigned => "unsigned",
            Kind::Altered => "altered",
            Kind::LogCut => "log-cut",
            Kind::AnchorReset => "anchor-reset",
            Kind::Quota => "quota",
            Kind::SourceBlocked => "source-blocked",
            Kind::VaultFailed => "vault-failed",
        }
    }
}

impl Kind {
    /// Si el monitor debe avisar: algo que no pasa en un uso normal.
    pub fn alert(self) -> bool {
        !matches!(
            self,
            Kind::LoginFailed
                | Kind::SuFailed
                | Kind::VaultFailed
                | Kind::FileDenied
                | Kind::PortBlocked
                | Kind::SlowDropped
                | Kind::AnchorReset
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    /// Segundos encendido la primera vez.
    pub at: u64,
    pub kind: Kind,
    /// 0 si no lo causa un proceso.
    pub pid: u32,
    pub value: u64,
    /// Veces seguidas.
    pub count: u64,
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Event {
            at,
            kind,
            pid,
            value,
            count,
        } = *self;
        let kind = kind.name();
        write!(
            f,
            "time={at}s type={kind} pid={pid} value={value} count={count}"
        )
    }
}

pub struct Log<const N: usize> {
    /// `at`, `kind | pid << 32`, `value` y `count`.
    slots: [[AtomicU64; 4]; N],
    /// Entradas escritas desde el arranque.
    written: AtomicU64,
    /// Las que ya están en disco: no admiten más repeticiones.
    saved: AtomicU64,
}

impl<const N: usize> Default for Log<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Log<N> {
    pub const fn new() -> Self {
        Log {
            slots: [const { [const { AtomicU64::new(0) }; 4] }; N],
            written: AtomicU64::new(0),
            saved: AtomicU64::new(0),
        }
    }

    pub fn emit(&self, at: u64, kind: Kind, pid: u32, value: u64) {
        let written = self.written.load(SeqCst);
        let who = kind as u64 | u64::from(pid) << 32;
        if written > self.saved.load(SeqCst) {
            let last = &self.slots[(written - 1) as usize % N];
            if last[1].load(SeqCst) == who && last[2].load(SeqCst) == value {
                last[3].fetch_add(1, SeqCst);
                return;
            }
        }
        let slot = &self.slots[written as usize % N];
        for (word, new) in slot.iter().zip([at, who, value, 1]) {
            word.store(new, SeqCst);
        }
        self.written.store(written + 1, SeqCst);
    }

    /// Las entradas que aún no se han guardado; desde ahora lo están.
    pub fn take_unsaved(&self) -> impl Iterator<Item = Event> + '_ {
        let written = self.written.load(SeqCst);
        let from = self.saved.swap(written, SeqCst).max(self.lost());
        self.events().skip((from - self.lost()) as usize)
    }

    /// El primer aviso desde la entrada `from` y por dónde seguir.
    pub fn next_alert(&self, from: u64) -> Option<(Event, u64)> {
        self.next(from, Kind::alert)
    }

    /// Como [`Self::next_alert`], con las que `wanted` elija.
    pub fn next(&self, from: u64, wanted: impl Fn(Kind) -> bool) -> Option<(Event, u64)> {
        let from = from.max(self.lost());
        self.events()
            .zip(self.lost() + 1..)
            .skip((from - self.lost()) as usize)
            .find(|(event, _)| wanted(event.kind))
    }

    /// Entradas que ya no están.
    pub fn lost(&self) -> u64 {
        self.written.load(SeqCst).saturating_sub(N as u64)
    }

    /// De la más antigua a la más reciente.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        (self.lost()..self.written.load(SeqCst)).filter_map(|index| {
            let [at, who, value, count] =
                core::array::from_fn(|i| self.slots[index as usize % N][i].load(SeqCst));
            Some(Event {
                at,
                kind: Kind::from(who & 0xFFFF_FFFF)?,
                pid: (who >> 32) as u32,
                value,
                count,
            })
        })
    }

    pub fn report(&self, out: &mut dyn Write) -> fmt::Result {
        if self.lost() > 0 {
            let lost = self.lost();
            writeln!(
                out,
                "{}: {lost}",
                tr!("older events lost", "eventos antiguos perdidos")
            )?;
        }
        if self.written.load(SeqCst) == 0 {
            return writeln!(
                out,
                "{}",
                tr!("no security events", "sin eventos de seguridad")
            );
        }
        self.events().try_for_each(|event| writeln!(out, "{event}"))
    }
}

/// El registro del sistema.
pub static LOG: Log<CAPACITY> = Log::new();

/// Anota en el registro del sistema algo que no causa un proceso.
pub fn record(kind: Kind) {
    record_value(kind, 0);
}

pub fn record_value(kind: Kind, value: u64) {
    LOG.emit(crate::system::uptime_seconds(), kind, 0, value);
}

/// El resumen que encadena `line` con la anterior.
fn link(previous: &str, line: &str) -> String {
    let digest = Sha256::new().chain_update(previous).chain_update(line);
    digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `line` tal como se guarda detrás de una con el resumen `previous`, que
/// pasa a ser el suyo.
fn chained(previous: &mut String, line: &str) -> String {
    *previous = link(previous, line);
    format!("{line} chain={previous}\n")
}

/// El resumen de la última línea del registro.
fn last_link(text: &str) -> &str {
    let last = text.lines().next_back().unwrap_or_default();
    last.rsplit_once(" chain=").map_or("", |p| p.1)
}

/// La primera línea (desde 1) que no encaja con las anteriores.
pub fn chain_break(text: &str) -> Option<usize> {
    let mut previous = String::new();
    text.lines().enumerate().find_map(|(number, line)| {
        let Some((body, found)) = line.rsplit_once(" chain=") else {
            return Some(number + 1);
        };
        previous = link(&previous, body);
        (previous != found).then_some(number + 1)
    })
}

/// Dónde se recuerda el registro fuera del disco: cuántas líneas tenía y el
/// resumen de la última. Con eso se nota que lo cortaron o lo rehicieron.
pub trait Anchor {
    fn load(&mut self) -> Option<(u64, [u8; 64])>;
    fn store(&mut self, lines: u64, link: &[u8; 64]) -> bool;
}

/// Si `text` aún contiene, en su sitio, la línea que se ancló.
fn holds(text: &str, (lines, link): (u64, [u8; 64])) -> bool {
    let line = (lines as usize)
        .checked_sub(1)
        .and_then(|at| text.lines().nth(at));
    let found = line.and_then(|line| line.rsplit_once(" chain="));
    lines == 0 || found.is_some_and(|(_, found)| found.as_bytes() == link)
}

fn contents(files: &mut Files) -> Option<String> {
    let path = path(files)?;
    let data = files.whole(&path).unwrap_or_default();
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// Lleva el ancla hasta el final del registro, si no lo han cortado: así la
/// prueba de un recorte no se borra sola. `None` sin ancla o si no se pudo
/// anotar.
fn anchor(files: &mut Files, text: &str) -> Option<bool> {
    let store = files.anchor.as_mut()?;
    let found = store.load();
    if found.is_some_and(|found| !holds(text, found)) {
        record(Kind::LogCut);
        return Some(false);
    }
    let link: [u8; 64] = last_link(text).as_bytes().try_into().ok()?;
    let end = (text.lines().count() as u64, link);
    // La memoria del firmware se gasta: solo se escribe lo que cambia.
    (found == Some(end) || store.store(end.0, &end.1)).then_some(true)
}
/// Da por bueno el registro actual, tras comprobar el administrador qué pasó.
pub fn reset(files: &mut Files, out: &mut dyn Write) -> fmt::Result {
    if files.live {
        let text = tr!(
            "live session: nothing is written",
            "sesión live: no se escribe nada"
        );
        return writeln!(out, "{text}");
    }
    record(Kind::AnchorReset);
    save(files);
    let done = files.as_root(|files| {
        let text = contents(files)?;
        let link: [u8; 64] = last_link(&text).as_bytes().try_into().ok()?;
        let lines = text.lines().count() as u64;
        files.anchor.as_mut()?.store(lines, &link).then_some(())
    });
    let text = match done {
        Some(()) => tr!("anchor updated", "ancla actualizada"),
        None => tr!("no anchor on this machine", "este equipo no tiene ancla"),
    };
    writeln!(out, "{text}")
}

/// El registro en disco, en el volumen del sistema.
fn path(files: &mut Files) -> Option<String> {
    let volume = (0..files.volume_count()).find(|&n| files.holds_system(n))?;
    let folder = format!("/{volume}/nano");
    if files.names(&folder).is_err() {
        files.mkdir(&folder).ok()?;
    }
    Some(format!("{folder}/security.log"))
}

/// Añade al registro en disco lo que aún no está y lo ancla en el acto: nada
/// escrito queda sin anclar. Sin volumen o con errores se pierde en disco, pero
/// sigue en memoria: nada se detiene.
pub fn save(files: &mut Files) {
    if files.live || LOG.written.load(SeqCst) == LOG.saved.load(SeqCst) {
        return;
    }
    files.as_root(|files| {
        let Some(path) = path(files) else {
            return;
        };
        let Some(old) = contents(files) else {
            return;
        };
        // Antes de añadir: que lo nuevo no tape un recorte.
        anchor(files, &old);
        let mut previous = String::from(last_link(&old));
        let new: String = LOG
            .take_unsaved()
            .map(|event| chained(&mut previous, &format!("{event}")))
            .collect();
        // Sale hacia fuera aunque el disco falle.
        if !new.is_empty() {
            files.outbox.push(new.clone());
        }
        if !new.is_empty() && files.add(&path, new.as_bytes()).is_err() {
            return;
        }
        if let Some(text) = contents(files) {
            anchor(files, &text);
        }
    });
}

/// A dónde copiar el registro: `log.remote = a.b.c.d[:puerto]` en
/// `/N/etc/security`. El puerto es el de syslog si no se dice.
pub fn remote(files: &mut Files) -> Option<([u8; 4], u16)> {
    let volume = (0..files.volume_count()).find(|&n| files.holds_system(n))?;
    let path = format!("/{volume}/etc/security");
    let data = files.as_root(|files| files.whole(&path)).ok()?;
    let policy = String::from_utf8_lossy(&data);
    let value = policy
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.trim() == "log.remote")
        .map(|(_, value)| value.trim())
        .next_back()?;
    let (ip, port) = value.split_once(':').unwrap_or((value, "514"));
    let mut parts = ip.split('.').map(|part| part.parse::<u8>().ok());
    let ip = [
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ];
    parts.next().is_none().then_some((ip, port.parse().ok()?))
}

/// Si el registro en disco está entero.
pub fn verify(files: &mut Files, out: &mut dyn Write) -> fmt::Result {
    save(files);
    let (text, anchored) = files.as_root(|files| {
        let text = contents(files);
        let anchored = text.as_ref().and_then(|text| anchor(files, text));
        (text, anchored)
    });
    let Some(text) = text else {
        return writeln!(out, "{}", tr!("no log on disk", "no hay registro en disco"));
    };
    if let Some(line) = chain_break(&text) {
        let altered = tr!("log altered at line", "registro alterado en la línea");
        return writeln!(out, "{altered} {line}");
    }
    let intact = tr!("log intact, lines", "registro íntegro, líneas");
    let lines = text.lines().count();
    match anchored {
        Some(true) => writeln!(out, "{intact}: {lines}"),
        Some(false) => writeln!(
            out,
            "{}",
            tr!(
                "log cut or rewritten: it does not match the firmware anchor",
                "registro cortado o rehecho: no coincide con el ancla del firmware"
            )
        ),
        None => writeln!(out, "{intact}: {lines} ({})", tr!("no anchor", "sin ancla")),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{boxed::Box, rc::Rc, string::String, vec, vec::Vec};
    use core::cell::Cell;

    #[test]
    fn the_remote_log_address_is_read_from_the_policy() {
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(vec![Box::new(disk)]);
        assert_eq!(remote(&mut files), None);
        files.mkdir("/0/etc").unwrap();
        for (line, wanted) in [
            ("log.remote = 10.0.2.2", Some(([10, 0, 2, 2], 514))),
            ("log.remote=10.0.2.2:6000", Some(([10, 0, 2, 2], 6000))),
            ("log.remote = 10.0.2", None),
            ("log.remote = host", None),
        ] {
            files.save("/0/etc/security", line.as_bytes()).unwrap();
            assert_eq!(remote(&mut files), wanted, "{line}");
        }
    }

    #[test]
    fn an_edited_or_deleted_line_breaks_the_chain() {
        let mut previous = String::new();
        let lines: Vec<String> = ["one", "two", "three"]
            .iter()
            .map(|line| chained(&mut previous, line))
            .collect();
        let text = lines.concat();
        assert_eq!(chain_break(&text), None);
        assert_eq!(last_link(&text), previous);
        assert_eq!(chain_break(&text.replace("two", "six")), Some(2));
        assert_eq!(chain_break(&[&lines[0][..], &lines[2]].concat()), Some(2));
    }

    #[test]
    fn whatever_is_written_is_anchored_at_once() {
        type Kept = Rc<Cell<Option<(u64, [u8; 64])>>>;
        struct Shared(Kept);
        impl Anchor for Shared {
            fn load(&mut self) -> Option<(u64, [u8; 64])> {
                self.0.get()
            }
            fn store(&mut self, lines: u64, link: &[u8; 64]) -> bool {
                self.0.set(Some((lines, *link)));
                true
            }
        }
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(vec![Box::new(disk)]);
        let kept = Rc::new(Cell::new(None));
        files.anchor_in(Box::new(Shared(kept.clone())));
        for value in [1, 2] {
            record_value(Kind::PortBlocked, value);
            save(&mut files);
            let text = contents(&mut files).unwrap();
            let (lines, link) = kept.get().unwrap();
            assert_eq!(lines, text.lines().count() as u64);
            assert_eq!(last_link(&text).as_bytes(), link);
        }
    }

    #[test]
    fn a_live_session_leaves_the_disks_alone() {
        let mut disk = crate::fat32::tests::Ram(vec![0; 4 << 20]);
        crate::exfat::create(&mut disk, 0, 8 << 10).unwrap();
        let mut files = Files::new(vec![Box::new(disk)]);
        files.live();
        record_value(Kind::PortBlocked, 3);
        save(&mut files);
        assert!(files.names("/0/nano").is_err());
    }

    #[test]
    fn the_anchor_notices_a_cut_or_rewritten_log() {
        let write = |lines: &[&str]| {
            let mut previous = String::new();
            let text: String = lines.iter().map(|l| chained(&mut previous, l)).collect();
            (text, previous)
        };
        let (text, link) = write(&["one", "two"]);
        let anchor = (2, link.as_bytes().try_into().unwrap());
        assert!(holds(&text, anchor));
        assert!(holds(&write(&["one", "two", "three"]).0, anchor));
        assert!(!holds(&write(&["one"]).0, anchor));
        assert!(!holds(&write(&["one", "six"]).0, anchor));
        assert!(!holds("", anchor));
    }

    #[test]
    fn the_monitor_sees_each_alert_once() {
        let log = Log::<4>::new();
        log.emit(1, Kind::LoginFailed, 0, 0);
        log.emit(2, Kind::Quota, 3, 1);
        log.emit(3, Kind::Unsigned, 0, 0);
        let (first, next) = log.next_alert(0).unwrap();
        assert_eq!(first.kind, Kind::Quota);
        let (second, next) = log.next_alert(next).unwrap();
        assert_eq!(second.kind, Kind::Unsigned);
        assert!(log.next_alert(next).is_none());
    }

    #[test]
    fn saved_entries_take_no_more_repeats() {
        let log = Log::<4>::new();
        log.emit(1, Kind::LoginFailed, 0, 0);
        assert_eq!(log.take_unsaved().count(), 1);
        log.emit(2, Kind::LoginFailed, 0, 0);
        assert_eq!(log.take_unsaved().count(), 1);
        assert_eq!(log.take_unsaved().count(), 0);
    }

    #[test]
    fn repeats_are_counted_in_one_entry() {
        let log = Log::<4>::new();
        for _ in 0..1000 {
            log.emit(1, Kind::LoginFailed, 0, 0);
        }
        let events: Vec<_> = log.events().collect();
        assert_eq!((events.len(), events[0].count, log.lost()), (1, 1000, 0));
    }

    #[test]
    fn a_flood_keeps_the_newest_and_counts_the_lost() {
        let log = Log::<4>::new();
        for value in 0..10 {
            log.emit(value, Kind::ServiceDenied, 7, value);
        }
        let values: Vec<_> = log.events().map(|e| (e.value, e.pid)).collect();
        assert_eq!(values, [(6, 7), (7, 7), (8, 7), (9, 7)]);
        assert_eq!(log.lost(), 6);
        let mut text = String::new();
        log.report(&mut text).unwrap();
        assert!(text.contains("type=service-denied pid=7 value=9 count=1"));
    }
}
