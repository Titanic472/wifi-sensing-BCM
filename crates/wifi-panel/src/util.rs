//! Drobne pomocnicze funkcje wspolne dla modulow panelu.

use std::net::SocketAddr;

use serde_json::Value;

/// Jak Python `round(x, digits)`: zaokraglenie dziesietne polowek do parzystej
/// na dokladnej wartosci binarnej (formatowanie Rust robi to samo).
pub(crate) fn py_round(x: f64, digits: usize) -> f64 {
    format!("{x:.digits$}").parse().unwrap_or(x)
}

/// Jak Python `f"{x:g}"` dla typowych wartosci (10.0 -> "10", 2.5 -> "2.5").
pub(crate) fn fmt_g(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// Adres do pokazania w URL: "localhost" dla petli zwrotnej i adresu nieokreslonego.
pub(crate) fn display_url(addr: &SocketAddr) -> String {
    let ip = addr.ip();
    let host = if ip.is_loopback() || ip.is_unspecified() {
        "localhost".to_string()
    } else if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    format!("http://{host}:{}/", addr.port())
}

/// Plaski obiekt JSON w formacie Python `json.dumps` (separatory ", " i ": ").
pub(crate) fn py_json_object(pairs: &[(&str, Value)]) -> String {
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}: {}", Value::String((*k).to_string()), v))
        .collect();
    format!("{{{}}}", body.join(", "))
}

/// Czesc "host:port" adresu Origin, jak `urlsplit(origin).netloc` w Pythonie.
pub(crate) fn origin_netloc(origin: &str) -> &str {
    let Some(pos) = origin.find("//") else {
        return "";
    };
    let rest = &origin[pos + 2..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    &rest[..end]
}

/// Dekoduje %XX (bledne sekwencje zostaja bez zmian).
pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Sciezka wzgledna bezpieczna do wyszukania w plikach statycznych (bez "..",
/// "." i sciezek bezwzglednych, takze po zdekodowaniu %XX).
pub(crate) fn safe_relative(path: &str) -> bool {
    let decoded = percent_decode(path);
    if decoded.is_empty() || decoded.starts_with('/') || decoded.contains('\\') || decoded.contains('\0') {
        return false;
    }
    !decoded.split('/').any(|segment| segment == ".." || segment == "." || segment.contains(':'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_like_python() {
        assert_eq!(py_round(1.23456, 3), 1.235);
        assert_eq!(py_round(0.125, 2), 0.12);
        assert_eq!(py_round(2.5, 0), 2.0);
        assert_eq!(fmt_g(10.0), "10");
        assert_eq!(fmt_g(2.5), "2.5");
    }

    #[test]
    fn origin_and_paths() {
        assert_eq!(origin_netloc("http://localhost:8080"), "localhost:8080");
        assert_eq!(origin_netloc("http://obca.strona/x"), "obca.strona");
        assert_eq!(origin_netloc("null"), "");
        assert!(safe_relative("js/app.js"));
        assert!(!safe_relative("../cli.py"));
        assert!(!safe_relative("%2e%2e/cli.py"));
        assert!(!safe_relative("/etc/passwd"));
        assert_eq!(percent_decode("a%2Eb%zz%4"), "a.b%zz%4");
        assert_eq!(py_json_object(&[("ok", Value::Bool(true)), ("key", Value::String("k".into()))]),
                   r#"{"ok": true, "key": "k"}"#);
    }
}
