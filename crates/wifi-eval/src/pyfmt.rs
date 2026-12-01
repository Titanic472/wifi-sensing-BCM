//! Tekst liczb i wartosci tak jak w Pythonie (str/repr), zeby wydruki i tabele
//! wygladaly jak w wersji Python.

use serde_json::Value;

/// Python `repr(float)`: najkrotszy zapis, ".0" dla liczb calkowitych,
/// notacja wykladnicza dla |x| < 1e-4 albo >= 1e16.
pub(crate) fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let a = x.abs();
    if !(1e-4..1e16).contains(&a) {
        // Rust: "1e-5", "1.5e16" -> Python: "1e-05", "1.5e+16"
        let s = format!("{x:e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exp.abs());
    }
    let s = format!("{x}");
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

/// Python `str(wartosc)` dla wartosci JSON (None, True, 1.5, 3, tekst).
pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) => {
            if n.is_f64() {
                float_repr(n.as_f64().unwrap_or(f64::NAN))
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// Python `repr(wartosc)` (teksty w apostrofach, slowniki {'k': v}).
pub(crate) fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(items) => {
            format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", "))
        }
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => py_str(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_python() {
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(2.5), "2.5");
        assert_eq!(float_repr(1e-5), "1e-05");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(py_str(&json!(3)), "3");
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_repr(&json!({"a.b": 1.5, "x": "t"})), "{'a.b': 1.5, 'x': 't'}");
    }
}
