//! Raport z oceny: wydruk po polsku w konsoli oraz eksport do JSON.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use wifi_sensing::config::ComponentKind;
use wifi_sensing::model::PRESENCE;
use wifi_sensing::pipeline::LAG_WARNING_S;

use crate::metrics::LABELS;
use crate::pyfmt::py_str;
use crate::replay::EvalReplay;

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or(f64::NAN)
}

fn int(v: &Value) -> i64 {
    v.as_i64().unwrap_or(0)
}

fn pct(x: &Value) -> String {
    if x.is_null() {
        "brak danych".into()
    } else {
        format!("{:.1}%", 100.0 * num(x))
    }
}

fn delay(s: &Value) -> String {
    if s.is_null() {
        "-".into()
    } else {
        format!("mediana {:.1} s, max {:.1} s", num(&s["median_s"]), num(&s["max_s"]))
    }
}

/// Wyniki jednego nagrania albo sumy (`summarize`) jako lista linii tekstu.
pub fn format_summary(title: &str, p: &Value, tolerance_s: f64) -> Vec<String> {
    let mut lines = vec![
        format!("--- {title}"),
        format!(
            "Oceniony czas: {:.0} s (w tym pusty pokoj {:.0} s), pomijane {:.1} s po kazdej zmianie etykiety",
            num(&p["evaluated_s"]),
            num(&p["empty_s"]),
            tolerance_s
        ),
    ];
    if int(&p["samples"]) == 0 {
        lines.push("Brak probek do oceny (brak etykiet albo cale nagranie to kalibracja)".into());
        return lines;
    }
    lines.push(format!("Dokladnosc (3 klasy):        {}", pct(&p["accuracy_3class"])));
    lines.push(format!(
        "Obecnosc tak/nie: dokladnosc {}, czulosc {}, specyficznosc {}",
        pct(&p["accuracy_presence"]),
        pct(&p["sensitivity"]),
        pct(&p["specificity"])
    ));
    let per_hour = &p["false_alarms_per_hour"];
    let mut fa = format!("Falszywe alarmy:             {}", int(&p["false_alarms"]));
    if !per_hour.is_null() {
        fa += &format!(" ({:.1} na godzine pustego pokoju)", num(per_hour));
    }
    lines.push(fa);
    lines.push(format!(
        "Wejscia wykryte:             {}/{} ({})",
        int(&p["entries"]) - int(&p["missed_entries"]),
        int(&p["entries"]),
        delay(&p["detection_delay"])
    ));
    lines.push(format!(
        "Wyjscia wygaszone:           {}/{} ({})",
        int(&p["exits"]) - int(&p["unextinguished_exits"]),
        int(&p["exits"]),
        delay(&p["clearing_delay"])
    ));
    for e in LABELS {
        let s = &p["delay_to_state"][e];
        let reached = if s.is_null() { 0 } else { int(&s["n"]) };
        let total = reached + int(&p["unreached_states"][e]);
        if total != 0 {
            lines.push(format!("Czas dojscia do {e:<19} {reached}/{total} ({})", delay(s)));
        }
    }
    let m = &p["confusion"];
    lines.push("Macierz pomylek (wiersz = prawda, kolumna = detektor, liczba probek):".into());
    lines.push(" ".repeat(20) + &LABELS.iter().map(|s| format!("{s:>20}")).collect::<String>());
    for e in LABELS {
        lines.push(format!("{e:<20}") + &LABELS.iter().map(|s| format!("{:>20}", int(&m[e][s]))).collect::<String>());
    }
    lines
}

/// Naglowek nagrania: parametry, kalibracja, zgodnosc z przebiegiem na zywo.
pub fn format_header(replay: &EvalReplay) -> Vec<String> {
    let mut lines = vec![format!("\n=== {}", replay.path)];
    if let Some(d) = replay.description.as_deref().filter(|d| !d.is_empty()) {
        lines.push(format!("Opis: {d}"));
    }
    let params = Value::Object(replay.config.component_params(ComponentKind::Detectors, PRESENCE));
    lines.push(format!(
        "Parametry: okno {} s, margines {}, percentyl {}, potwierdzenia {}{}",
        py_str(&params["window_s"]),
        py_str(&params["margin"]),
        py_str(&params["percentile"]),
        py_str(&params["confirmations"]),
        if replay.overridden { " (NADPISANE)" } else { " (jak na zywo)" }
    ));
    if let Some(presence) = replay
        .calibration
        .as_ref()
        .and_then(|c| c.detectors.get(PRESENCE))
        .filter(|p| p.as_object().is_some_and(|o| !o.is_empty()))
    {
        lines.push(format!(
            "Kalibracja: {:.1} pakietow/s, okno {} pakietow, progi: ruch {:.4}, odchylenie {:.3}",
            num(&presence["packets_per_s"]),
            py_str(&presence["window"]),
            num(&presence["motion_threshold"]),
            num(&presence["deviation_threshold"])
        ));
    }
    for reason in &replay.trace.calibration_errors {
        lines.push(format!("[BLAD KALIBRACJI] {reason}"));
    }
    if replay.max_lag_s > LAG_WARNING_S {
        lines.push(format!(
            "[UWAGA] Opoznienie odbioru do {:.1} s: program nie nadazal za odbiornikiem, wiec czasy \
             etykiet i decyzji sa przesuniete wzgledem tego, co dzialo sie w pokoju",
            replay.max_lag_s
        ));
    }
    if replay.trace.label_changes.is_empty() {
        lines.push("[UWAGA] Nagranie nie ma etykiet - nie da sie policzyc skutecznosci".into());
    }
    if let Some(consistent) = replay.live_consistent() {
        lines.push(format!(
            "Zgodnosc z przebiegiem na zywo: {} ({} zmian stanu w odtworzeniu, {} na zywo)",
            if consistent { "TAK" } else { "NIE" },
            replay.trace.transitions.len(),
            replay.trace.live_transitions().len()
        ));
    }
    lines
}

/// Wpis jednego nagrania w pliku JSON.
pub fn recording_record(replay: &EvalReplay, summary: &Value) -> Value {
    json!({
        "description": replay.description,
        "params": replay.config.component_params(ComponentKind::Detectors, PRESENCE),
        "params_overridden": replay.overridden,
        "live_consistent": replay.live_consistent(),
        "max_lag_s": replay.max_lag_s,
        "results": summary,
    })
}

/// Zapisuje {"tolerance_s", "recordings": {sciezka: wpis}, "total"}.
pub fn write_json(path: &Path, tolerance_s: f64, recordings: &Map<String, Value>, total: Option<&Value>) -> std::io::Result<PathBuf> {
    let data = json!({"tolerance_s": tolerance_s, "recordings": recordings, "total": total});
    write_pretty(path, &data)
}

/// JSON z wcieciem 2 (tworzy katalogi).
pub(crate) fn write_pretty(path: &Path, data: &Value) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
    std::fs::write(path, text)?;
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{summarize, Counts};

    #[test]
    fn empty_summary_has_no_samples_line() {
        let lines = format_summary("Wyniki", &summarize(&Counts::empty()), 3.0);
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains("pomijane 3.0 s"));
        assert!(lines[2].starts_with("Brak probek"));
    }

    #[test]
    fn full_summary_lines() {
        let mut c = Counts::empty();
        c.confusion[0][0] = 10;
        c.confusion[2][2] = 5;
        c.evaluated_s = 15.0;
        c.empty_s = 10.0;
        c.entries = 1;
        c.detection_delays = vec![0.5];
        c.state_delays[2] = vec![0.5];
        let lines = format_summary("Wyniki", &summarize(&c), 3.0);
        assert!(lines.contains(&"Dokladnosc (3 klasy):        100.0%".to_string()));
        assert!(lines.iter().any(|l| l == "Wejscia wykryte:             1/1 (mediana 0.5 s, max 0.5 s)"));
        assert!(lines.iter().any(|l| l.starts_with("Czas dojscia do OBECNOSC_RUCH       1/1")));
        assert_eq!(lines.last().unwrap(), &format!("{:<20}{:>20}{:>20}{:>20}", "OBECNOSC_RUCH", 0, 0, 5));
    }
}
