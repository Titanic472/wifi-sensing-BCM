//! Metryki oceny na recznie zrobionych przebiegach (Trace bez potoku);
//! port tests/test_evaluation_metrics.py.

use wifi_eval::metrics::label_index;
use wifi_eval::{count_trace, merge_counts, summarize, Counts};
use wifi_sensing::events::{Sample, Trace};
use wifi_sensing::model::State;

const E: State = State::Empty;
const S: State = State::Static;
const M: State = State::Motion;

/// states: [(od_czasu, stan)] - stan detektora od tej chwili; probka co 1 s.
fn make_trace(
    label_changes: &[(f64, State)],
    states: &[(f64, State)],
    end: f64,
    transitions: Option<Vec<(f64, State, State)>>,
    excluded: &[(f64, f64)],
) -> Trace {
    let mut tr = Trace::new("presence");
    tr.label_changes = label_changes.iter().map(|(t, s)| (*t, s.as_str().to_string())).collect();
    tr.calibration_intervals = excluded.to_vec();
    let n = end as usize;
    for i in 0..n {
        let t = i as f64;
        let (mut lab, mut t_lab) = (None, None);
        for (tc, l) in &tr.label_changes {
            if *tc <= t {
                lab = Some(l.clone());
                t_lab = Some(*tc);
            }
        }
        let mut state = None;
        for (ts, s) in states {
            if *ts <= t {
                state = Some(*s);
            }
        }
        tr.samples.push(Sample {
            t,
            label: lab,
            label_time: t_lab,
            state,
            motion_score: Some(0.0),
            deviation_score: Some(0.0),
        });
    }
    tr.transitions = transitions.unwrap_or_else(|| {
        let mut out = Vec::new();
        let mut prev: Option<State> = None;
        for (ts, s) in states {
            if let Some(p) = prev {
                if *s != p {
                    out.push((*ts, p, *s));
                }
            }
            prev = Some(*s);
        }
        out
    });
    tr
}

fn idx(s: State) -> usize {
    label_index(s.as_str()).unwrap()
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

#[test]
fn perfect_run_with_delays() {
    let tr = make_trace(&[(0.0, E), (20.0, M), (40.0, E)], &[(0.0, E), (21.0, M), (43.0, E)], 60.0, None, &[]);
    let s = summarize(&count_trace(&tr, 3.0));
    assert_eq!(s["entries"], 1);
    assert_eq!(s["missed_entries"], 0);
    assert!(approx(s["detection_delay"]["median_s"].as_f64().unwrap(), 1.0));
    assert_eq!(s["exits"], 1);
    assert!(approx(s["clearing_delay"]["median_s"].as_f64().unwrap(), 3.0));
    assert_eq!(s["false_alarms"], 0);
    // w tolerancji (3 s po zmianie etykiety) nie oceniamy, wiec bledne probki nie licza sie
    assert_eq!(s["accuracy_3class"], 1.0);
    assert!(s["confusion"]["PUSTO"]["PUSTO"].as_u64().unwrap() > 0);
    assert!(s["confusion"]["OBECNOSC_RUCH"]["OBECNOSC_RUCH"].as_u64().unwrap() > 0);
}

#[test]
fn false_alarm_counted_only_when_room_empty_and_outside_tolerance() {
    let tr = make_trace(
        &[(0.0, E), (30.0, M)],
        &[(0.0, E), (10.0, M), (12.0, E), (31.0, M)],
        50.0,
        Some(vec![(10.0, E, M), (12.0, M, E), (31.0, E, M)]),
        &[],
    );
    let c = count_trace(&tr, 3.0);
    assert_eq!(c.false_alarms, 1);
    assert_eq!(c.false_alarm_times, vec![10.0]);
    let s = summarize(&c);
    assert!(approx(s["false_alarms_per_hour"].as_f64().unwrap(), 1.0 / (c.empty_s / 3600.0)));
    assert!(s["specificity"].as_f64().unwrap() < 1.0);
}

#[test]
fn false_alarm_inside_tolerance_ignored() {
    // etykieta PUSTO ustawiona w t=10, "alarm" w t=11: to jeszcze reakcja na poprzedni stan
    let tr = make_trace(
        &[(0.0, M), (10.0, E)],
        &[(0.0, M), (5.0, E), (11.0, M)],
        40.0,
        Some(vec![(5.0, M, E), (11.0, E, M)]),
        &[],
    );
    assert_eq!(count_trace(&tr, 3.0).false_alarms, 0);
    assert_eq!(count_trace(&tr, 0.5).false_alarms, 1);
}

#[test]
fn missed_entry_and_unreached_state() {
    let tr = make_trace(&[(0.0, E), (20.0, M), (40.0, E)], &[(0.0, E)], 60.0, None, &[]);
    let c = count_trace(&tr, 3.0);
    assert_eq!((c.entries, c.missed_entries), (1, 1));
    assert!(c.detection_delays.is_empty());
    assert_eq!(c.unreached_states[idx(M)], 1);
    let s = summarize(&c);
    assert!(s["detection_delay"].is_null());
    assert_eq!(s["sensitivity"], 0.0);
}

#[test]
fn excluded_interval_dropped_from_everything() {
    // w przedziale kalibracji detektor "myli sie" i ma falszywy alarm
    let tr = make_trace(
        &[(0.0, E)],
        &[(0.0, E), (10.0, M), (20.0, E)],
        40.0,
        Some(vec![(10.0, E, M), (20.0, M, E)]),
        &[(5.0, 25.0)],
    );
    let c = count_trace(&tr, 3.0);
    assert_eq!(c.false_alarms, 0);
    assert_eq!(c.confusion[idx(E)][idx(M)], 0);
    assert!(c.evaluated_s < 40.0 - 20.0 + 1.0);
}

#[test]
fn no_labels_means_nothing_to_evaluate() {
    let tr = make_trace(&[], &[(0.0, E)], 20.0, None, &[]);
    let s = summarize(&count_trace(&tr, 3.0));
    assert_eq!(s["samples"], 0);
    assert!(s["accuracy_3class"].is_null());
    assert!(s["false_alarms_per_hour"].is_null());
}

#[test]
fn merge_counts_sums_and_pools_delays() {
    let a = count_trace(&make_trace(&[(0.0, E), (20.0, M)], &[(0.0, E), (22.0, M)], 40.0, None, &[]), 3.0);
    let b = count_trace(&make_trace(&[(0.0, E), (20.0, M)], &[(0.0, E), (24.0, M)], 40.0, None, &[]), 3.0);
    let t = merge_counts(&[a.clone(), b.clone()]);
    assert_eq!(t.entries, 2);
    let mut delays = t.detection_delays.clone();
    delays.sort_by(f64::total_cmp);
    assert_eq!(delays, vec![2.0, 4.0]);
    assert!(approx(t.evaluated_s, a.evaluated_s + b.evaluated_s));
    let s = summarize(&t);
    assert_eq!(s["detection_delay"]["n"], 2);
    assert!(approx(s["detection_delay"]["median_s"].as_f64().unwrap(), 3.0));
    assert_eq!(
        s["samples"].as_u64().unwrap(),
        summarize(&a)["samples"].as_u64().unwrap() + summarize(&b)["samples"].as_u64().unwrap()
    );
}

#[test]
fn static_label_counts_in_its_own_row() {
    let tr = make_trace(&[(0.0, S)], &[(0.0, S)], 10.0, None, &[]);
    let c = count_trace(&tr, 3.0);
    assert!(c.confusion[idx(S)][idx(S)] > 0);
    assert_eq!(merge_counts(&[]), Counts::empty());
}

#[test]
fn summary_keys_in_python_order() {
    let s = summarize(&Counts::empty());
    let keys: Vec<&String> = s.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "samples", "evaluated_s", "empty_s", "accuracy_3class", "accuracy_presence", "sensitivity",
            "specificity", "false_alarms", "false_alarms_per_hour", "entries", "missed_entries",
            "detection_delay", "exits", "unextinguished_exits", "clearing_delay", "delay_to_state",
            "unreached_states", "confusion",
        ]
    );
    assert!(s["samples"].is_u64() && s["evaluated_s"].is_f64());
}
