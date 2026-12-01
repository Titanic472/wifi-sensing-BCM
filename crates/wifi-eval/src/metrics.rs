//! Metryki skutecznosci detektora obecnosci: porownanie decyzji z etykietami.
//!
//! Dziala na obserwacjach z potoku (`events::Trace`). Dwa kroki:
//!
//! ```text
//! count_trace(trace, tolerance_s) -> surowe liczniki jednego nagrania
//!                                    (daja sie sumowac: merge_counts)
//! summarize(counts)               -> metryki pochodne (obiekt JSON z kluczami
//!                                    angielskimi, jak w testach regresji)
//! ```
//!
//! Etykiety i stany sa porownywane jako tekst (etykieta w nagraniu moze byc
//! dowolnym tekstem; stany detektora to `State::as_str()`).

use serde_json::{json, Map, Value};
use wifi_sensing::events::Trace;

pub const STATE_EMPTY: &str = "PUSTO";
pub const PRESENCE: [&str; 2] = ["OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU"];
/// Kolejnosc etykiet w macierzy pomylek i wynikach (jak w Pythonie).
pub const LABELS: [&str; 3] = ["PUSTO", "OBECNOSC_BEZ_RUCHU", "OBECNOSC_RUCH"];
/// Przerwy dluzsze niz to nie licza sie do czasu oceny.
pub const MAX_DT_S: f64 = 1.0;
pub const DEFAULT_TOLERANCE_S: f64 = 3.0;

const EMPTY_IDX: usize = 0;

/// Surowe liczniki jednego (albo kilku zsumowanych) nagran.
/// Tablice `[_; 3]` sa indeksowane jak `LABELS`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    /// confusion[etykieta][stan_detektora] - liczba probek
    pub confusion: [[u64; 3]; 3],
    pub evaluated_s: f64,
    pub empty_s: f64,
    pub false_alarms: u64,
    pub false_alarm_times: Vec<f64>,
    pub entries: u64,
    pub missed_entries: u64,
    pub detection_delays: Vec<f64>,
    pub exits: u64,
    pub unextinguished_exits: u64,
    pub clearing_delays: Vec<f64>,
    pub state_delays: [Vec<f64>; 3],
    pub unreached_states: [u64; 3],
}

impl Counts {
    /// Puste liczniki (Python empty_counts).
    pub fn empty() -> Counts {
        Counts::default()
    }

    /// confusion[etykieta][stan] po nazwach (0 dla nieznanych).
    pub fn confusion_at(&self, label: &str, state: &str) -> u64 {
        match (label_index(label), label_index(state)) {
            (Some(e), Some(s)) => self.confusion[e][s],
            _ => 0,
        }
    }
}

/// Indeks etykiety w `LABELS` (None = nie jest etykieta oceny).
pub fn label_index(text: &str) -> Option<usize> {
    LABELS.iter().position(|l| *l == text)
}

fn is_presence(text: &str) -> bool {
    PRESENCE.contains(&text)
}

/// Python bisect.bisect_right.
fn bisect_right(values: &[f64], x: f64) -> usize {
    let (mut lo, mut hi) = (0usize, values.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if x < values[mid] {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    lo
}

struct Row<'a> {
    t: f64,
    label: Option<&'a str>,
    t_label: Option<f64>,
    state: Option<&'static str>,
}

/// Surowe liczniki dla jednego nagrania.
///
/// Probki tuz po zmianie etykiety (krocej niz `tolerance_s` s) nie sa
/// oceniane: detektor potrzebuje chwili (okno + potwierdzenia), a etykieta
/// wpisywana reka tez nie jest idealnie w punkt. Przedzialy kalibracji
/// (trace.calibration_intervals) sa pomijane w calosci.
pub fn count_trace(trace: &Trace, tolerance_s: f64) -> Counts {
    let samples: Vec<Row> = trace
        .samples
        .iter()
        .map(|s| Row {
            t: s.t,
            label: s.label.as_deref(),
            t_label: s.label_time,
            state: s.state.map(|st| st.as_str()),
        })
        .collect();
    let excluded = &trace.calibration_intervals;
    let changes: Vec<(f64, &str)> = trace.label_changes.iter().map(|(t, l)| (*t, l.as_str())).collect();
    let change_times: Vec<f64> = changes.iter().map(|(t, _)| *t).collect();

    let is_excluded = |t: f64| excluded.iter().any(|(a, b)| *a <= t && t < *b);
    let label_at = |t: f64| -> (Option<f64>, Option<&str>) {
        let i = bisect_right(&change_times, t);
        if i == 0 {
            (None, None)
        } else {
            let (tc, l) = changes[i - 1];
            (Some(tc), Some(l))
        }
    };
    let state_idx = |r: &Row| r.state.and_then(label_index);

    let mut out = Counts::empty();

    // Macierz pomylek i czas oceny
    for (i, row) in samples.iter().enumerate() {
        let (Some(e), Some(s)) = (row.label.and_then(label_index), state_idx(row)) else {
            continue;
        };
        if is_excluded(row.t) {
            continue;
        }
        if let Some(t_label) = row.t_label {
            if row.t - t_label < tolerance_s {
                continue;
            }
        }
        out.confusion[e][s] += 1;
        let dt = match samples.get(i + 1) {
            Some(next) => {
                let gap = next.t - row.t;
                // Python min(gap, MAX_DT_S)
                if MAX_DT_S < gap {
                    MAX_DT_S
                } else {
                    gap
                }
            }
            None => 0.0,
        };
        out.evaluated_s += dt;
        if e == EMPTY_IDX {
            out.empty_s += dt;
        }
    }

    // Falszywe alarmy: przejscie PUSTO -> obecnosc, gdy pokoj byl pusty
    for (t, previous, new) in &trace.transitions {
        if previous.as_str() != STATE_EMPTY || !is_presence(new.as_str()) {
            continue;
        }
        let (t_label, label) = label_at(*t);
        if label != Some(STATE_EMPTY) || is_excluded(*t) {
            continue;
        }
        if let Some(t_label) = t_label {
            if t - t_label < tolerance_s {
                continue;
            }
        }
        out.false_alarm_times.push(*t);
    }
    out.false_alarms = out.false_alarm_times.len() as u64;

    // Opoznienia: dla kazdej zmiany etykiety szukamy pierwszej probki,
    // w ktorej detektor doszedl do wlasciwego stanu (przed kolejna zmiana)
    let end = samples.last().map(|r| r.t).unwrap_or(0.0);
    for i in 1..changes.len() {
        let (t0, target) = changes[i];
        let previous = changes[i - 1].1;
        let (Some(target_idx), Some(_)) = (label_index(target), label_index(previous)) else {
            continue;
        };
        if is_excluded(t0) {
            continue;
        }
        let t1 = if i + 1 < changes.len() { changes[i + 1].0 } else { end };
        let window: Vec<&Row> = samples
            .iter()
            .filter(|p| t0 <= p.t && p.t < t1 && state_idx(p).is_some() && !is_excluded(p.t))
            .collect();

        match window.iter().find(|p| p.state == Some(target)) {
            None => out.unreached_states[target_idx] += 1,
            Some(p) => out.state_delays[target_idx].push(p.t - t0),
        }

        if previous == STATE_EMPTY && is_presence(target) {
            out.entries += 1;
            match window.iter().find(|p| p.state.is_some_and(is_presence)) {
                None => out.missed_entries += 1,
                Some(p) => out.detection_delays.push(p.t - t0),
            }
        } else if is_presence(previous) && target == STATE_EMPTY {
            out.exits += 1;
            match window.iter().find(|p| p.state == Some(STATE_EMPTY)) {
                None => out.unextinguished_exits += 1,
                Some(p) => out.clearing_delays.push(p.t - t0),
            }
        }
    }
    out
}

/// Laczy surowe liczniki z wielu nagran.
pub fn merge_counts(list: &[Counts]) -> Counts {
    let mut total = Counts::empty();
    for c in list {
        for e in 0..3 {
            for s in 0..3 {
                total.confusion[e][s] += c.confusion[e][s];
            }
            total.state_delays[e].extend_from_slice(&c.state_delays[e]);
            total.unreached_states[e] += c.unreached_states[e];
        }
        total.evaluated_s += c.evaluated_s;
        total.empty_s += c.empty_s;
        total.false_alarms += c.false_alarms;
        total.entries += c.entries;
        total.missed_entries += c.missed_entries;
        total.exits += c.exits;
        total.unextinguished_exits += c.unextinguished_exits;
        total.detection_delays.extend_from_slice(&c.detection_delays);
        total.clearing_delays.extend_from_slice(&c.clearing_delays);
        total.false_alarm_times.extend_from_slice(&c.false_alarm_times);
    }
    total
}

/// Suma jak numpy (np.sum / np.mean na tablicy 1-D): sumowanie parami.
pub fn pairwise_sum(a: &[f64]) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut res = 0.0;
        for x in a {
            res += x;
        }
        res
    } else if n <= 128 {
        let mut r = [0.0f64; 8];
        r.copy_from_slice(&a[..8]);
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise_sum(&a[..n2]) + pairwise_sum(&a[n2..])
    }
}

/// np.median (srodkowa wartosc albo srednia dwoch srodkowych).
fn median(values: &[f64]) -> f64 {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        pairwise_sum(&v[n / 2 - 1..n / 2 + 1]) / 2.0
    }
}

/// {"n", "median_s", "mean_s", "max_s"} albo null dla pustej listy.
pub fn delay_stats(values: &[f64]) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    json!({
        "n": values.len(),
        "median_s": median(values),
        "mean_s": pairwise_sum(values) / values.len() as f64,
        "max_s": max,
    })
}

fn ratio(a: f64, b: f64) -> Value {
    if b != 0.0 {
        json!(a / b)
    } else {
        Value::Null
    }
}

/// Metryki pochodne z surowych licznikow (klucze i kolejnosc jak w Pythonie).
pub fn summarize(c: &Counts) -> Value {
    let m = &c.confusion;
    let total: u64 = m.iter().flatten().sum();
    let correct: u64 = (0..3).map(|i| m[i][i]).sum();
    let presence: Vec<usize> = PRESENCE.iter().filter_map(|p| label_index(p)).collect();
    let tp: u64 = presence.iter().flat_map(|&e| presence.iter().map(move |&s| m[e][s])).sum();
    let fn_: u64 = presence.iter().map(|&e| m[e][EMPTY_IDX]).sum();
    let fp: u64 = presence.iter().map(|&s| m[EMPTY_IDX][s]).sum();
    let tn = m[EMPTY_IDX][EMPTY_IDX];
    let empty_hours = c.empty_s / 3600.0;

    let mut delay_to_state = Map::new();
    let mut unreached = Map::new();
    let mut confusion = Map::new();
    for (e, name) in LABELS.iter().enumerate() {
        delay_to_state.insert(name.to_string(), delay_stats(&c.state_delays[e]));
        unreached.insert(name.to_string(), json!(c.unreached_states[e]));
        let mut row = Map::new();
        for (s, state) in LABELS.iter().enumerate() {
            row.insert(state.to_string(), json!(m[e][s]));
        }
        confusion.insert(name.to_string(), Value::Object(row));
    }

    json!({
        "samples": total,
        "evaluated_s": c.evaluated_s,
        "empty_s": c.empty_s,
        "accuracy_3class": ratio(correct as f64, total as f64),
        "accuracy_presence": ratio((tp + tn) as f64, total as f64),
        "sensitivity": ratio(tp as f64, (tp + fn_) as f64),
        "specificity": ratio(tn as f64, (tn + fp) as f64),
        "false_alarms": c.false_alarms,
        "false_alarms_per_hour": ratio(c.false_alarms as f64, empty_hours),
        "entries": c.entries,
        "missed_entries": c.missed_entries,
        "detection_delay": delay_stats(&c.detection_delays),
        "exits": c.exits,
        "unextinguished_exits": c.unextinguished_exits,
        "clearing_delay": delay_stats(&c.clearing_delays),
        "delay_to_state": delay_to_state,
        "unreached_states": unreached,
        "confusion": confusion,
    })
}

/// Skrot: (surowe liczniki, metryki) dla jednego Trace.
pub fn evaluate_trace(trace: &Trace, tolerance_s: f64) -> (Counts, Value) {
    let counts = count_trace(trace, tolerance_s);
    let summary = summarize(&counts);
    (counts, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairwise_matches_numpy_layout() {
        let v: Vec<f64> = (0..300).map(|i| (i as f64) * 0.1).collect();
        let naive: f64 = v.iter().sum();
        assert!((pairwise_sum(&v) - naive).abs() < 1e-9);
        assert_eq!(pairwise_sum(&[1.0, 2.0]), 3.0);
        assert_eq!(median(&[3.0, 1.0, 2.0, 4.0]), 2.5);
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
    }

    #[test]
    fn bisect_like_python() {
        assert_eq!(bisect_right(&[0.0, 20.0, 40.0], 20.0), 2);
        assert_eq!(bisect_right(&[0.0, 20.0, 40.0], -1.0), 0);
        assert_eq!(bisect_right(&[], 5.0), 0);
    }
}
