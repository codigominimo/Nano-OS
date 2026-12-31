//! security-web: qué peticiones HTTP se atienden y qué archivo piden.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No se entiende.
    Bad,
    /// Método que no sea `GET` o `HEAD`.
    Method,
    /// Ruta que intenta salir de la carpeta o ver lo oculto.
    Forbidden,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request<'a> {
    pub head: bool,
    /// Sin la `/` inicial ni la consulta; vacía es la portada.
    pub path: &'a str,
}

/// Lo más larga que puede ser una ruta.
pub const PATH: usize = 200;

/// Si `path`, sin `/` inicial, se queda dentro de la carpeta y no nombra nada
/// oculto. No se admiten códigos `%`: no hay forma de colar otra cosa.
pub fn safe(path: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_./".contains(&b);
    let visible = |part: &str| !part.is_empty() && !part.starts_with('.');
    path.len() <= PATH
        && path.bytes().all(plain)
        && (path.is_empty() || path.split('/').all(visible))
}

pub fn parse(request: &[u8]) -> Result<Request<'_>, Refusal> {
    let end = request.iter().position(|&b| b == b'\r' || b == b'\n');
    let line = end.and_then(|end| core::str::from_utf8(&request[..end]).ok());
    let mut words = line.ok_or(Refusal::Bad)?.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(Refusal::Bad);
    };
    if !version.starts_with("HTTP/1.") {
        return Err(Refusal::Bad);
    }
    let head = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return Err(Refusal::Method),
    };
    let target = target.split(['?', '#']).next().unwrap_or_default();
    let path = target.strip_prefix('/').ok_or(Refusal::Bad)?;
    let path = path.strip_suffix('/').unwrap_or(path);
    match safe(path) {
        true => Ok(Request { head, path }),
        false => Err(Refusal::Forbidden),
    }
}

/// El tipo de contenido según la extensión; sin ella, HTML.
pub fn content_type(path: &str) -> &'static str {
    let extension = path.rsplit_once('.').map_or("", |p| p.1);
    match extension {
        "" | "html" | "htm" => "text/html; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "css" => "text/css",
        "js" => "text/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_requests_inside_the_folder_pass() {
        let get = |line: &'static str| parse(line.as_bytes()).map(|r| (r.head, r.path));
        assert_eq!(get("GET / HTTP/1.0\r\n"), Ok((false, "")));
        assert_eq!(get("HEAD /a/b.css?x=1 HTTP/1.1\r\n"), Ok((true, "a/b.css")));
        assert_eq!(get("POST / HTTP/1.0\r\n"), Err(Refusal::Method));
        for bad in ["GET /", "GET / x y\r\n", "GET x HTTP/1.0\r\n", "\r\n", ""] {
            assert_eq!(get(bad), Err(Refusal::Bad), "{bad}");
        }
    }

    #[test]
    fn nothing_outside_the_folder_is_named() {
        for path in ["..", "a/../b", ".hidden", "/x", "a//b", "a%2e", "a\\b"] {
            assert!(!safe(path), "{path}");
        }
        assert!(safe("") && safe("css/site.css"));
    }
}
