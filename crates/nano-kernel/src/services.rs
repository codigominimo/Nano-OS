//! `kill <pid>` y `systemctl`: parar y arrancar los servicios. Cada plataforma
//! lleva sus procesos; aquí solo se entiende la orden.

/// Lo que pide una de las dos órdenes.
#[derive(Debug, PartialEq, Eq)]
pub enum Action<'a> {
    Kill(usize),
    /// `systemctl` a secas o `systemctl list-units`.
    List,
    Status(&'a str),
    Start(&'a str),
    Stop(&'a str),
    Restart(&'a str),
}

pub fn parse(line: &[u8]) -> Option<Action<'_>> {
    let mut words = core::str::from_utf8(line).ok()?.split_ascii_whitespace();
    let order = words.next()?;
    let (first, second) = (words.next(), words.next());
    if words.next().is_some() {
        return None;
    }
    match (order, first, second) {
        ("kill", Some(pid), None) => pid.parse().ok().map(Action::Kill),
        ("systemctl", None | Some("list-units"), None) => Some(Action::List),
        ("systemctl", Some("status"), Some(name)) => Some(Action::Status(name)),
        ("systemctl", Some("start"), Some(name)) => Some(Action::Start(name)),
        ("systemctl", Some("stop"), Some(name)) => Some(Action::Stop(name)),
        ("systemctl", Some("restart"), Some(name)) => Some(Action::Restart(name)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_orders() {
        assert_eq!(parse(b"kill 3"), Some(Action::Kill(3)));
        assert_eq!(parse(b"systemctl"), Some(Action::List));
        assert_eq!(parse(b"systemctl stop httpd"), Some(Action::Stop("httpd")));
        for bad in [
            "kill",
            "kill x",
            "kill 1 2",
            "systemctl stop",
            "systemctl go a",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad}");
        }
    }
}
