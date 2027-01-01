//! Los usuarios del sistema, como en Linux: cada uno con su carpeta
//! `/N/home/<nombre>`, administrador o normal, y contraseña opcional.
//!
//! Se guardan en `/N/etc/passwd` del primer volumen FAT32, una línea
//! `nombre:papel:sal:resumen` por usuario. Sin ese archivo solo existe `user`,
//! administrador y sin contraseña. Aún no hay permisos sobre los archivos: los
//! usuarios ordenan, no protegen frente a quien use la consola.

use crate::files::Files;
use crate::vault::{self, Order};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use nano_abi::tr;
use sha2::{Digest, Sha256};

/// El que hay sin haber creado ninguno.
pub const FIRST: &str = "user";
/// Vueltas del resumen: encarecen probar contraseñas.
const ROUNDS: u32 = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Account {
    name: String,
    admin: bool,
    /// Sal y resumen en hexadecimal; vacíos sin contraseña.
    salt: String,
    hash: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest(salt: &str, password: &str) -> String {
    let mut found = Sha256::digest([salt, password].concat());
    for _ in 1..ROUNDS {
        found = Sha256::new()
            .chain_update(found)
            .chain_update(password)
            .finalize();
    }
    hex(&found)
}

impl Account {
    fn new(name: &str, admin: bool) -> Self {
        Account {
            name: name.into(),
            admin,
            salt: String::new(),
            hash: String::new(),
        }
    }

    fn open(&self, password: &str) -> bool {
        self.hash.is_empty() || digest(&self.salt, password) == self.hash
    }

    fn set(&mut self, password: &str) {
        (self.salt, self.hash) = Default::default();
        if password.is_empty() {
            return;
        }
        // Basta con que la sal no se repita.
        let mut random = [0; 16];
        rand_core::RngCore::fill_bytes(&mut crate::entropy::Rng, &mut random);
        let seed = [
            &random[..],
            self.name.as_bytes(),
            crate::system::date().unwrap_or_default().as_bytes(),
            crate::system::uptime().as_bytes(),
        ]
        .concat();
        self.salt = hex(&Sha256::digest(seed)[..16]);
        self.hash = digest(&self.salt, password);
    }
}

fn volume(files: &mut Files) -> Option<usize> {
    (0..files.volume_count()).find(|&n| files.holds_system(n))
}

fn load(files: &mut Files) -> Vec<Account> {
    let data = volume(files)
        .and_then(|v| files.as_root(|files| files.whole(&format!("/{v}/etc/passwd")).ok()));
    let text = String::from_utf8(data.unwrap_or_default()).unwrap_or_default();
    let found: Vec<Account> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line.split(':');
            Some(Account {
                name: parts.next()?.into(),
                admin: parts.next()? == "admin",
                salt: parts.next()?.into(),
                hash: parts.next()?.into(),
            })
        })
        .collect();
    match found.is_empty() {
        true => alloc::vec![Account::new(FIRST, true)],
        false => found,
    }
}

fn save(files: &mut Files, accounts: &[Account]) -> Result<(), String> {
    files.as_root(|files| write(files, accounts))
}

fn write(files: &mut Files, accounts: &[Account]) -> Result<(), String> {
    let volume = volume(files)
        .ok_or_else(|| String::from(tr!("no disk to keep users", "no hay disco para usuarios")))?;
    let folder = format!("/{volume}/etc");
    if files.stat(&folder).is_err() {
        files.mkdir(&folder).map_err(|e| e.explain())?;
    }
    let text: String = accounts
        .iter()
        .map(|a| {
            let role = if a.admin { "admin" } else { "normal" };
            format!("{}:{role}:{}:{}\n", a.name, a.salt, a.hash)
        })
        .collect();
    let path = format!("{folder}/passwd");
    files
        .save(&path, text.as_bytes())
        .map_err(|e| e.explain().into())
}

/// Crea la carpeta del usuario; si no se puede, se queda sin ella.
fn home(files: &mut Files, name: &str) {
    // Quien lo pide es administrador, así que la carpeta queda como de `name`.
    if let Some(volume) = volume(files) {
        for path in [format!("/{volume}/home"), format!("/{volume}/home/{name}")] {
            if files.stat(&path).is_err() {
                let _ = files.mkdir(&path);
            }
        }
    }
}

/// La carpeta del usuario actual, si existe.
pub(crate) fn home_of(files: &mut Files) -> Option<String> {
    let path = format!("/{}/home/{}", volume(files)?, files.user);
    files.stat(&path).is_ok().then_some(path)
}

pub(crate) fn exists(files: &mut Files, name: &str) -> bool {
    load(files).iter().any(|a| a.name == name)
}

pub fn is_admin(files: &mut Files) -> bool {
    let name = files.user.clone();
    load(files).iter().any(|a| a.name == name && a.admin)
}

/// Si hay que identificarse al arrancar: alguien tiene contraseña.
pub(crate) fn protected(files: &mut Files) -> bool {
    load(files).iter().any(|a| !a.hash.is_empty())
}

/// Si se han creado usuarios: entonces `logout` vuelve a preguntar quién es.
pub(crate) fn created(files: &mut Files) -> bool {
    let accounts = load(files);
    accounts.len() > 1 || protected(files)
}

/// Lo que se está preguntando por la consola.
pub(crate) enum Ask {
    Login,
    LoginPassword(String),
    Su(String),
    /// Contraseña nueva de un usuario.
    New(String),
    Retype(String, String),
    /// Conceder los permisos del paquete en esta ruta.
    Install(String),
    /// La contraseña del almacén de secretos.
    Vault(Order),
    /// La de un almacén nuevo, otra vez.
    VaultRepeat(Order, String),
    /// El valor de un secreto, con la contraseña ya puesta.
    VaultValue(Order, String),
}

impl Ask {
    pub(crate) fn prompt(&self) -> &'static str {
        match self {
            Ask::Login => "login: ",
            Ask::Install(_) => tr!("Allow? [y/N] ", "¿Permitir? [s/N] "),
            Ask::New(_) => tr!("New password: ", "Contraseña nueva: "),
            Ask::Retype(..) => tr!("Retype new password: ", "Repite la contraseña: "),
            Ask::LoginPassword(_) | Ask::Su(_) => tr!("Password: ", "Contraseña: "),
            Ask::Vault(_) => tr!("Vault password: ", "Contraseña del almacén: "),
            Ask::VaultRepeat(..) => tr!("Retype vault password: ", "Repite la contraseña: "),
            Ask::VaultValue(..) => tr!("Secret: ", "Secreto: "),
        }
    }

    /// Las contraseñas no se ven.
    pub(crate) fn hidden(&self) -> bool {
        !matches!(self, Ask::Login | Ask::Install(_))
    }

    /// Lo contestado; devuelve la pregunta siguiente.
    pub(crate) fn answer(
        self,
        text: &str,
        files: &mut Files,
        previous: &mut Vec<String>,
        out: &mut dyn Write,
    ) -> Option<Ask> {
        let accounts = load(files);
        let find = |name: &str| accounts.iter().find(|a| a.name == name);
        match self {
            Ask::Login => {
                if text.is_empty() {
                    return Some(Ask::Login);
                }
                match find(text) {
                    Some(account) if account.hash.is_empty() => {
                        enter(files, text);
                        None
                    }
                    // Sin decir si el nombre existe.
                    _ => Some(Ask::LoginPassword(text.into())),
                }
            }
            Ask::LoginPassword(_) if held(files, out) => Some(Ask::Login),
            Ask::Su(_) if held(files, out) => None,
            Ask::LoginPassword(name) => match find(&name).filter(|a| a.open(text)) {
                Some(_) => {
                    files.guard.succeeded();
                    enter(files, &name);
                    None
                }
                None => {
                    files.guard.failed(crate::system::uptime_seconds());
                    crate::audit::record(crate::audit::Kind::LoginFailed);
                    let _ = writeln!(out, "{}", tr!("Login incorrect", "Acceso incorrecto"));
                    Some(Ask::Login)
                }
            },
            Ask::Su(name) => {
                match find(&name).filter(|a| a.open(text)) {
                    Some(_) => {
                        files.guard.succeeded();
                        previous.push(files.user.clone());
                        enter(files, &name);
                    }
                    None => {
                        files.guard.failed(crate::system::uptime_seconds());
                        crate::audit::record(crate::audit::Kind::SuFailed);
                        let failure = tr!("authentication failure", "contraseña incorrecta");
                        let _ = writeln!(out, "su: {failure}");
                    }
                }
                None
            }
            Ask::New(name) => Some(Ask::Retype(name, text.into())),
            Ask::Vault(_) if held(files, out) => None,
            Ask::Vault(order) => {
                if !vault::exists(files) && matches!(order, Order::Set(_)) {
                    if text.len() < vault::SHORTEST {
                        let short = tr!("at least 8 characters", "al menos 8 caracteres");
                        let _ = writeln!(out, "vault: {short}");
                        return None;
                    }
                    return Some(Ask::VaultRepeat(order, text.into()));
                }
                // La contraseña se comprueba antes de pedir nada más.
                match vault::load(files, text) {
                    Ok(_) => files.guard.succeeded(),
                    Err(problem) => {
                        if problem == vault::Failure::Locked {
                            files.guard.failed(crate::system::uptime_seconds());
                            crate::audit::record(crate::audit::Kind::VaultFailed);
                        }
                        let _ = writeln!(out, "vault: {}", problem.explain());
                        return None;
                    }
                }
                if matches!(order, Order::Set(_)) {
                    return Some(Ask::VaultValue(order, text.into()));
                }
                finish(files, &order, text, "", out);
                None
            }
            Ask::VaultRepeat(order, first) => {
                if first != text {
                    let differ = tr!("passwords do not match", "las contraseñas no coinciden");
                    let _ = writeln!(out, "{differ}");
                    return None;
                }
                Some(Ask::VaultValue(order, first))
            }
            Ask::VaultValue(order, password) => {
                finish(files, &order, &password, text, out);
                None
            }
            Ask::Install(source) => {
                // Cualquier otra respuesta es que no.
                let yes = tr!("y", "s");
                if text.trim().eq_ignore_ascii_case(yes) {
                    let order = alloc::format!("install -y {source}");
                    crate::manager::command(files, &order, out);
                } else {
                    crate::manager::not_installed(out);
                }
                None
            }
            Ask::Retype(name, first) => {
                if first != text {
                    let _ = writeln!(
                        out,
                        "{}",
                        tr!("passwords do not match", "las contraseñas no coinciden")
                    );
                    return None;
                }
                let mut accounts = accounts;
                if let Some(account) = accounts.iter_mut().find(|a| a.name == name) {
                    account.set(text);
                }
                if let Err(problem) = save(files, &accounts) {
                    let _ = writeln!(out, "passwd: {problem}");
                }
                None
            }
        }
    }
}

fn finish(files: &mut Files, order: &Order, password: &str, value: &str, out: &mut dyn Write) {
    if let Err(problem) = vault::apply(files, order, password, value, out) {
        let _ = writeln!(out, "vault: {}", problem.explain());
    }
}

/// Si hay que esperar antes de mirar otra contraseña, y lo dice.
fn held(files: &Files, out: &mut dyn Write) -> bool {
    let wait = files.guard.wait(crate::system::uptime_seconds());
    if wait == 0 {
        return false;
    }
    crate::audit::record_value(crate::audit::Kind::LoginBlocked, wait);
    let again = tr!("too many attempts, wait", "demasiados intentos, espera");
    let _ = writeln!(out, "{again} {wait}s");
    true
}

fn enter(files: &mut Files, name: &str) {
    files.user = name.into();
    files.admin = is_admin(files);
    let start = home_of(files).unwrap_or_default();
    let _ = files.change(if start.is_empty() { "/" } else { &start });
}

/// Vuelve al usuario anterior a un `su`.
pub(crate) fn leave(files: &mut Files, previous: &mut Vec<String>) -> bool {
    match previous.pop() {
        Some(name) => {
            enter(files, &name);
            true
        }
        None => false,
    }
}

fn valid(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// `adduser`, `deluser`, `passwd` y `su`. Devuelve lo que falta preguntar.
pub(crate) fn command(
    order: &str,
    words: &[&str],
    files: &mut Files,
    previous: &mut Vec<String>,
    out: &mut dyn Write,
) -> Option<Ask> {
    match run(order, words, files, previous, out) {
        Ok(ask) => ask,
        Err(problem) => {
            files.status = 1;
            let _ = if problem.is_empty() {
                let usage = crate::shell::COMMANDS.iter().find(|c| c.0 == order);
                writeln!(
                    out,
                    "{}: {}",
                    tr!("usage", "uso"),
                    usage.map_or(order, |c| c.1)
                )
            } else {
                writeln!(out, "{order}: {problem}")
            };
            None
        }
    }
}

fn run(
    order: &str,
    words: &[&str],
    files: &mut Files,
    previous: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<Option<Ask>, String> {
    let mut accounts = load(files);
    let admin = is_admin(files);
    let current = files.user.clone();
    let exists = |accounts: &[Account], name: &str| accounts.iter().any(|a| a.name == name);
    let denied = || {
        String::from(tr!(
            "only an administrator can",
            "solo un administrador puede"
        ))
    };
    let unknown = |name: &str| format!("{name}: {}", tr!("no such user", "no existe"));
    let secret = |name: &str| {
        let bad = tr!("bad name", "nombre no válido");
        match vault::valid(name) {
            true => Ok(String::from(name)),
            false => Err(format!("{name}: {bad}")),
        }
    };
    match (order, words) {
        ("vault", ["list"]) => Ok(Some(Ask::Vault(Order::List))),
        ("vault", ["get", name]) => Ok(Some(Ask::Vault(Order::Get(secret(name)?)))),
        ("vault", ["set", name]) => Ok(Some(Ask::Vault(Order::Set(secret(name)?)))),
        ("vault", ["rm", name]) => Ok(Some(Ask::Vault(Order::Remove(secret(name)?)))),
        ("adduser", [name]) | ("adduser", ["--admin", name]) => {
            if !admin {
                return Err(denied());
            }
            if !valid(name) {
                return Err(format!("{name}: {}", tr!("bad name", "nombre no válido")));
            }
            if exists(&accounts, name) {
                return Err(format!("{name}: {}", tr!("already exists", "ya existe")));
            }
            accounts.push(Account::new(name, words.len() == 2));
            save(files, &accounts)?;
            home(files, name);
            Ok(Some(Ask::New((*name).into())))
        }
        ("deluser", [name]) => {
            if !admin {
                return Err(denied());
            }
            if !exists(&accounts, name) {
                return Err(unknown(name));
            }
            if *name == current || previous.iter().any(|p| p == name) {
                return Err(tr!("that user is logged in", "ese usuario está dentro").into());
            }
            // Quien borra es otro administrador, así que siempre queda uno.
            accounts.retain(|a| a.name != *name);
            save(files, &accounts)?;
            Ok(None)
        }
        ("passwd", [] | [_]) => {
            let name = words.first().copied().unwrap_or(&current);
            if name != current && !admin {
                return Err(denied());
            }
            if !exists(&accounts, name) {
                return Err(unknown(name));
            }
            if volume(files).is_none() {
                save(files, &accounts)?;
            }
            Ok(Some(Ask::New(name.into())))
        }
        ("su", [] | [_]) => {
            let name = match words.first() {
                Some(name) => *name,
                None => accounts.iter().find(|a| a.admin).map_or(FIRST, |a| &a.name),
            };
            let target = accounts.iter().find(|a| a.name == name);
            let target = target.ok_or_else(|| unknown(name))?;
            // Un administrador entra sin contraseña, como `root`.
            if !admin && !target.hash.is_empty() {
                return Ok(Some(Ask::Su(name.into())));
            }
            let _ = out;
            previous.push(current);
            enter(files, name);
            Ok(None)
        }
        _ => Err(String::new()),
    }
}
