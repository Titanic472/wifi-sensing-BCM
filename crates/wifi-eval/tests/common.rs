//! Wspolne pomocnicze dla testow wifi-eval.
#![allow(dead_code)]

use std::path::PathBuf;

use serde_json::Value;

/// Katalog nagran wzorcowych (tests/data w korzeniu repozytorium).
pub fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data")
}

pub fn golden(name: &str) -> PathBuf {
    data_dir().join(format!("{name}.tsv"))
}

pub fn expected(name: &str) -> Value {
    let text = std::fs::read_to_string(data_dir().join(format!("{name}.expected.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Porownuje zagniezdzone struktury: float z tolerancja (gdy oczekiwany jest
/// float), reszta dokladnie - jak tests/helpers.py assert_close.
pub fn assert_close(actual: &Value, expected: &Value, path: &str) {
    match expected {
        Value::Object(e) => {
            let a = actual.as_object().unwrap_or_else(|| panic!("{path}: oczekiwano obiektu, jest {actual}"));
            let ak: Vec<&String> = a.keys().collect();
            let ek: Vec<&String> = e.keys().collect();
            let (mut aks, mut eks) = (ak.clone(), ek.clone());
            aks.sort();
            eks.sort();
            assert_eq!(aks, eks, "{path}: rozne klucze");
            for (k, v) in e {
                assert_close(&a[k], v, &format!("{path}.{k}"));
            }
        }
        Value::Array(e) => {
            let a = actual.as_array().unwrap_or_else(|| panic!("{path}: oczekiwano listy"));
            assert_eq!(a.len(), e.len(), "{path}: rozna dlugosc");
            for (i, (x, y)) in a.iter().zip(e).enumerate() {
                assert_close(x, y, &format!("{path}[{i}]"));
            }
        }
        Value::Number(n) if n.is_f64() => {
            let e = n.as_f64().unwrap();
            let a = actual.as_f64().unwrap_or_else(|| panic!("{path}: oczekiwano liczby, jest {actual}"));
            let tol = (1e-9 * e.abs()).max(1e-12);
            assert!((a - e).abs() <= tol, "{path}: {a} != {e}");
        }
        Value::Number(n) => {
            assert!(actual.is_i64() || actual.is_u64(), "{path}: oczekiwano liczby calkowitej, jest {actual}");
            assert_eq!(actual.as_i64(), n.as_i64(), "{path}");
        }
        other => assert_eq!(actual, other, "{path}"),
    }
}
