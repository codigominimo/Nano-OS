//! security-core: qué puede pedir cada servicio. Lo que no está declarado se
//! deniega. Las aplicaciones tienen sus propias reglas en [`crate::app`].
//!
//! La tabla va en el kernel, así que un programa no puede darse permisos.

use nano_abi::call;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Atender la red.
    Network,
    /// La pantalla, el teclado y el ratón.
    Display,
    /// Ejecutar órdenes de consola.
    Command,
    /// Leer el modelo de IA.
    Model,
    /// Leer los avisos de seguridad.
    Audit,
    /// Bloquear un origen de la red.
    Respond,
}

/// A quién puede mandar mensajes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Peers {
    /// Solo al proceso con este nombre.
    Only(&'static str),
    Any,
    None,
}

/// El registro: a quien avisan los servicios.
const LOGGER: Peers = Peers::Only("logger");

fn service(name: &str) -> (&'static [Capability], Peers) {
    use Capability::{Audit, Command, Display, Model, Network, Respond};
    match name {
        "desktop" => (&[Display, Command], LOGGER),
        "httpd" => (&[Network], LOGGER),
        "beacon" => (&[], LOGGER),
        "secmon" => (&[Audit], LOGGER),
        "secids" => (&[Audit, Respond], LOGGER),
        "storyteller" => (&[Model], LOGGER),
        // Programas de prueba del initrd.
        "echo" | "client" | "prober" => (&[], Peers::Any),
        _ => (&[], Peers::None),
    }
}

/// Lo que exige la llamada `number`, si exige algo.
fn needed(number: u64) -> Option<Capability> {
    match number {
        call::NET_RECEIVE | call::NET_REPLY | call::NET_FILE => Some(Capability::Network),
        call::DISPLAY_OPEN | call::INPUT_WAIT | call::INPUT_POLL => Some(Capability::Display),
        call::COMMAND => Some(Capability::Command),
        call::MODEL_OPEN => Some(Capability::Model),
        call::SEC_EVENT | call::SEC_PROBE => Some(Capability::Audit),
        call::SEC_BLOCK => Some(Capability::Respond),
        _ => None,
    }
}

/// Si el servicio `name` puede hacer la llamada `number`.
pub fn allows(name: &str, number: u64) -> bool {
    needed(number).is_none_or(|capability| service(name).0.contains(&capability))
}

/// Si el servicio `from` puede mandar un mensaje al proceso `to`.
pub fn may_send(from: &str, to: &str) -> bool {
    match service(from).1 {
        Peers::Only(name) => name == to,
        Peers::Any => true,
        Peers::None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_get_only_what_they_declare() {
        assert!(allows("httpd", call::NET_RECEIVE) && allows("httpd", call::NET_REPLY));
        for number in [call::DISPLAY_OPEN, call::COMMAND, call::MODEL_OPEN] {
            assert!(!allows("httpd", number));
        }
        assert!(allows("desktop", call::COMMAND) && !allows("desktop", call::NET_RECEIVE));
        assert!(allows("storyteller", call::MODEL_OPEN));
        assert!(allows("secmon", call::SEC_EVENT) && !allows("httpd", call::SEC_EVENT));
        assert!(allows("secids", call::SEC_BLOCK) && !allows("secmon", call::SEC_BLOCK));
        for number in [
            call::NET_RECEIVE,
            call::NET_REPLY,
            call::DISPLAY_OPEN,
            call::INPUT_WAIT,
            call::INPUT_POLL,
            call::COMMAND,
            call::MODEL_OPEN,
        ] {
            assert!(!allows("unknown", number));
        }
        assert!(allows("unknown", call::EXIT) && allows("unknown", call::LOG));
    }

    #[test]
    fn messages_go_only_to_declared_peers() {
        assert!(may_send("httpd", "logger"));
        assert!(!may_send("httpd", "desktop"));
        assert!(!may_send("unknown", "logger"));
        assert!(may_send("echo", "client"));
    }
}
