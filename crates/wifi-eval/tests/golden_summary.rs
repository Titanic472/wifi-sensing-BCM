//! Regresja metryk: odtworzenie nagran wzorcowych musi dawac te same metryki
//! co wersja Python (tests/data/*.expected.json, klucz "summary").

mod common;

use common::{assert_close, expected, golden};
use wifi_eval::{count_trace, summarize, DEFAULT_TOLERANCE_S};
use wifi_sensing::app::replay_recording;

fn check(name: &str) {
    let result = replay_recording(&golden(name), None).expect("odtworzenie");
    let summary = summarize(&count_trace(&result.trace, DEFAULT_TOLERANCE_S));
    assert_close(&summary, &expected(name)["summary"], &format!("{name}.summary"));
}

#[test]
fn summary_empty() {
    check("empty");
}

#[test]
fn summary_enter_exit() {
    check("enter_exit");
}

#[test]
fn summary_recalibration() {
    check("recalibration");
}

#[test]
fn golden_is_meaningful() {
    let e = expected("empty");
    assert_eq!(e["summary"]["false_alarms"], 0);
    for name in ["enter_exit", "recalibration"] {
        assert!(expected(name)["summary"]["entries"].as_i64().unwrap() >= 1);
    }
}
