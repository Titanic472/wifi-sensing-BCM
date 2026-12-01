//! Przeglad parametrow (grid search) do porownan R&D: kazda kombinacja wartosci
//! jest odtwarzana na kazdym nagraniu, a wyniki sa sumowane po nagraniach.
//!
//! ```text
//! wifi-sensing experiment "nagrania/*.tsv" \
//!     --grid detectors.presence.margin=1.5,2,3 --grid detectors.presence.window_s=1,2
//! ```

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::metrics::{count_trace, merge_counts, summarize};
use crate::pyfmt::{float_repr, py_repr, py_str};
use crate::replay::{replay_for_evaluation, EvalError};
use crate::report::write_pretty;

/// (klucz metryki, naglowek kolumny)
pub const COLUMNS: [(&str, &str); 8] = [
    ("accuracy_3class", "Dokladnosc 3 klasy"),
    ("accuracy_presence", "Dokladnosc obecnosc"),
    ("sensitivity", "Czulosc"),
    ("specificity", "Specyficznosc"),
    ("false_alarms", "Falszywe alarmy"),
    ("false_alarms_per_hour", "FA / h"),
    ("missed_entries", "Pominiete wejscia"),
    ("median_detection_delay_s", "Mediana opoznienia wykrycia (s)"),
];

/// Siatka: [(klucz_konfiguracji, [wartosci])] w kolejnosci z linii polecen.
pub type Grid = Vec<(String, Vec<Value>)>;

/// Jeden wiersz tabeli (jedna kombinacja parametrow).
#[derive(Clone, Debug, PartialEq)]
pub struct ExperimentRow {
    /// klucz -> wartosc (kolejnosc jak w siatce)
    pub params: Map<String, Value>,
    /// metryki zsumowane po nagraniach (`summarize`)
    pub summary: Value,
    /// ile nagran sie udalo
    pub recordings: usize,
    pub median_detection_delay_s: Option<f64>,
}

impl ExperimentRow {
    pub fn to_json(&self) -> Value {
        json!({
            "params": self.params,
            "summary": self.summary,
            "recordings": self.recordings,
            "median_detection_delay_s": self.median_detection_delay_s,
        })
    }

    fn value(&self, key: &str) -> Value {
        if key == "median_detection_delay_s" {
            json!(self.median_detection_delay_s)
        } else {
            self.summary.get(key).cloned().unwrap_or(Value::Null)
        }
    }
}

/// Tekst z linii polecen -> bool, int, float albo tekst.
pub fn parse_value(text: &str) -> Value {
    let trimmed = text.trim();
    let low = trimmed.to_lowercase();
    if low == "true" || low == "false" {
        return Value::Bool(low == "true");
    }
    let digits = trimmed.replace('_', "");
    if let Ok(i) = digits.parse::<i64>() {
        return Value::from(i);
    }
    if let Ok(x) = digits.parse::<f64>() {
        if x.is_finite() {
            return Value::from(x);
        }
    }
    Value::String(trimmed.to_string())
}

/// ["a.b.c=1,2", ...] -> [("a.b.c", [1, 2]), ...] (kolejnosc zachowana).
pub fn parse_grid(specs: &[String]) -> Result<Grid, String> {
    let mut grid: Grid = Vec::new();
    for spec in specs {
        let (path, values, sep) = match spec.split_once('=') {
            Some((p, v)) => (p.trim(), v, true),
            None => (spec.trim(), "", false),
        };
        let items: Vec<&str> = values.split(',').filter(|v| !v.trim().is_empty()).collect();
        if !sep || path.is_empty() || items.is_empty() {
            return Err(format!(
                "zly format --grid {}: oczekiwano klucz=wartosc1,wartosc2",
                py_repr(&Value::String(spec.clone()))
            ));
        }
        if grid.iter().any(|(p, _)| p == path) {
            return Err(format!("klucz {path} podany w --grid wiecej niz raz"));
        }
        grid.push((path.to_string(), items.into_iter().map(parse_value).collect()));
    }
    Ok(grid)
}

/// Wszystkie kombinacje (ostatni klucz zmienia sie najszybciej); pusta siatka = [{}].
fn combinations(grid: &Grid) -> Vec<Vec<(String, Value)>> {
    let mut combos: Vec<Vec<(String, Value)>> = vec![Vec::new()];
    for (key, values) in grid {
        let mut next = Vec::with_capacity(combos.len() * values.len());
        for combo in &combos {
            for v in values {
                let mut c = combo.clone();
                c.push((key.clone(), v.clone()));
                next.push(c);
            }
        }
        combos = next;
    }
    combos
}

/// Odtwarza kazde nagranie dla kazdej kombinacji z siatki.
///
/// Pusta siatka = jedna kombinacja bez zmian (punkt odniesienia). Nieznane
/// klucze (i blad pierwszego nagrania) koncza od razu bledem, zanim zacznie
/// sie praca; pozniejsze bledy pojedynczych nagran sa tylko wypisywane.
pub fn run_experiment(
    recordings: &[PathBuf],
    grid: &Grid,
    tolerance_s: f64,
    calibration: Option<&Path>,
    calib_recording: Option<&Path>,
    log: &mut dyn FnMut(&str),
) -> Result<Vec<ExperimentRow>, EvalError> {
    let combos = combinations(grid);
    if recordings.is_empty() {
        return Err(EvalError::Other("brak nagran".into()));
    }
    replay_for_evaluation(&recordings[0], &combos[0], calibration, calib_recording)?;

    let mut rows = Vec::with_capacity(combos.len());
    for (i, overrides) in combos.iter().enumerate() {
        let mut counts = Vec::new();
        for path in recordings {
            match replay_for_evaluation(path, overrides, calibration, calib_recording) {
                Ok(replay) => counts.push(count_trace(&replay.trace, tolerance_s)),
                Err(e) => log(&format!("[BLAD] {}: {e}", path.display())),
            }
        }
        let used = counts.len();
        let summary = summarize(&merge_counts(&counts));
        let median = summary["detection_delay"]["median_s"].as_f64();
        let params: Map<String, Value> = overrides.iter().cloned().collect();
        let shown = if params.is_empty() { "bez zmian".to_string() } else { py_repr(&Value::Object(params.clone())) };
        log(&format!("[{}/{}] {shown}", i + 1, combos.len()));
        rows.push(ExperimentRow { params, summary, recordings: used, median_detection_delay_s: median });
    }
    Ok(rows)
}

// ---------------------------------------------------------------- formaty

fn cell(key: &str, row: &ExperimentRow) -> String {
    let v = row.value(key);
    if v.is_null() {
        return "-".into();
    }
    let x = v.as_f64().unwrap_or(f64::NAN);
    if key.starts_with("accuracy") || key.starts_with("sensitivity") || key.starts_with("specificity") {
        format!("{:.1}%", 100.0 * x)
    } else if key == "false_alarms_per_hour" {
        format!("{x:.1}")
    } else if key == "median_detection_delay_s" {
        format!("{x:.2}")
    } else {
        py_str(&v)
    }
}

/// (naglowki, wiersze tekstu) wspolne dla konsoli i Markdown.
pub fn table_rows(rows: &[ExperimentRow], grid_keys: &[String]) -> (Vec<String>, Vec<Vec<String>>) {
    let mut headers: Vec<String> = grid_keys.to_vec();
    headers.extend(COLUMNS.iter().map(|(_, title)| title.to_string()));
    let body = rows
        .iter()
        .map(|row| {
            let mut cells: Vec<String> =
                grid_keys.iter().map(|k| py_str(row.params.get(k).unwrap_or(&Value::Null))).collect();
            cells.extend(COLUMNS.iter().map(|(key, _)| cell(key, row)));
            cells
        })
        .collect();
    (headers, body)
}

pub fn format_text(rows: &[ExperimentRow], grid_keys: &[String]) -> String {
    let (headers, body) = table_rows(rows, grid_keys);
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(i, h)| body.iter().map(|r| r[i].chars().count()).fold(h.chars().count(), usize::max))
        .collect();
    let line = |cells: &[String]| -> String {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c:>w$}", w = *w))
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut out = vec![line(&headers), line(&widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>())];
    out.extend(body.iter().map(|r| line(r)));
    out.join("\n")
}

pub fn format_markdown(rows: &[ExperimentRow], grid_keys: &[String]) -> String {
    let (headers, body) = table_rows(rows, grid_keys);
    let mut out = vec![
        format!("| {} |", headers.join(" | ")),
        format!("|{}|", headers.iter().map(|_| "---").collect::<Vec<_>>().join("|")),
    ];
    out.extend(body.iter().map(|r| format!("| {} |", r.join(" | "))));
    out.join("\n") + "\n"
}

pub fn write_markdown(path: &Path, rows: &[ExperimentRow], grid_keys: &[String]) -> std::io::Result<PathBuf> {
    write_text(path, &format_markdown(rows, grid_keys))
}

/// Pole CSV jak modul csv Pythona (QUOTE_MINIMAL).
fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn csv_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Number(n) if n.is_f64() => float_repr(n.as_f64().unwrap_or(f64::NAN)),
        other => py_str(other),
    }
}

/// Surowe liczby (bez formatowania procentow), jedna linia na kombinacje.
pub fn write_csv(path: &Path, rows: &[ExperimentRow], grid_keys: &[String]) -> std::io::Result<PathBuf> {
    let mut lines = Vec::new();
    let mut header: Vec<String> = grid_keys.iter().map(|k| csv_field(k)).collect();
    header.extend(COLUMNS.iter().map(|(k, _)| csv_field(k)));
    lines.push(header.join(","));
    for row in rows {
        let mut cells: Vec<String> =
            grid_keys.iter().map(|k| csv_field(&csv_value(row.params.get(k).unwrap_or(&Value::Null)))).collect();
        cells.extend(COLUMNS.iter().map(|(k, _)| csv_field(&csv_value(&row.value(k)))));
        lines.push(cells.join(","));
    }
    let mut text = lines.join("\r\n");
    text.push_str("\r\n");
    write_text(path, &text)
}

pub fn write_json(path: &Path, rows: &[ExperimentRow], tolerance_s: f64) -> std::io::Result<PathBuf> {
    let data = json!({
        "tolerance_s": tolerance_s,
        "rows": rows.iter().map(ExperimentRow::to_json).collect::<Vec<_>>(),
    });
    write_pretty(path, &data)
}

fn write_text(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Counts;

    #[test]
    fn grid_types() {
        let grid = parse_grid(&["a.b.c=1,2.5,true,abc".into(), "x.y=3".into()]).unwrap();
        assert_eq!(
            grid,
            vec![
                ("a.b.c".to_string(), vec![json!(1), json!(2.5), json!(true), json!("abc")]),
                ("x.y".to_string(), vec![json!(3)]),
            ]
        );
        assert!(grid[0].1[0].is_i64() && grid[0].1[1].is_f64());
        for bad in ["brak_znaku_rownosci", "k=", "=1"] {
            assert!(parse_grid(&[bad.into()]).is_err(), "{bad}");
        }
        assert!(parse_grid(&["k=1".into(), "k=2".into()]).is_err());
    }

    #[test]
    fn product_order_last_key_fastest() {
        let grid = parse_grid(&["a=1,2".into(), "b=x,y".into()]).unwrap();
        let combos = combinations(&grid);
        let flat: Vec<String> = combos.iter().map(|c| format!("{}{}", py_str(&c[0].1), py_str(&c[1].1))).collect();
        assert_eq!(flat, ["1x", "1y", "2x", "2y"]);
        assert_eq!(combinations(&Vec::new()), vec![Vec::new()]);
    }

    #[test]
    fn tables() {
        let mut c = Counts::empty();
        c.confusion[0][0] = 9;
        c.confusion[0][2] = 1;
        c.empty_s = 3600.0;
        c.false_alarms = 1;
        let summary = summarize(&c);
        let row = ExperimentRow {
            params: [("m".to_string(), json!(1.5))].into_iter().collect(),
            summary,
            recordings: 1,
            median_detection_delay_s: None,
        };
        let keys = vec!["m".to_string()];
        let md = format_markdown(std::slice::from_ref(&row), &keys);
        let lines: Vec<&str> = md.trim().lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("| m | Dokladnosc 3 klasy |"));
        assert_eq!(lines[2], "| 1.5 | 90.0% | 90.0% | - | 90.0% | 1 | 1.0 | 0 | - |");
        let text = format_text(std::slice::from_ref(&row), &keys);
        assert_eq!(text.lines().count(), 3);
    }
}
