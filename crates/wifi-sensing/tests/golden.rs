//! Testy regresji: odtworzenie nagran wzorcowych (tests/data, nagrane wersja
//! Python) musi dawac dokladnie te same decyzje i progi co w chwili ich
//! wygenerowania (tests/data/*.expected.json). Metryki (summary) sprawdza
//! crate wifi-eval.

use std::path::PathBuf;

use serde_json::Value;
use wifi_sensing::app::replay_recording;
use wifi_sensing::formats;

const NAMES: [&str; 3] = ["empty", "enter_exit", "recalibration"];

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data")
}

fn expected(name: &str) -> Value {
    let text = std::fs::read_to_string(data_dir().join(format!("{name}.expected.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn approx(a: f64, e: f64, what: &str) {
    let tol = 1e-9 * e.abs().max(a.abs()).max(1e-300);
    assert!((a - e).abs() <= tol, "{what}: {a} != {e}");
}

fn transitions_json(list: &[(f64, String, String)]) -> Vec<(f64, String, String)> {
    list.to_vec()
}

fn expected_transitions(v: &Value) -> Vec<(f64, String, String)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let t = t.as_array().unwrap();
            (t[0].as_f64().unwrap(), t[1].as_str().unwrap().to_string(), t[2].as_str().unwrap().to_string())
        })
        .collect()
}

#[test]
fn golden_recordings_replay_exactly() {
    for name in NAMES {
        let exp = expected(name);
        let result = replay_recording(&data_dir().join(format!("{name}.tsv")), None).unwrap();
        let trace = &result.trace;

        // Zmiany stanu: dokladnie te same czasy i stany
        let actual = transitions_json(&trace.transitions_text());
        assert_eq!(actual, expected_transitions(&exp["transitions"]), "{name}: transitions");
        // Na zywo == odtworzenie
        assert_eq!(trace.live_transitions(), actual, "{name}: live transitions");
        assert_eq!(expected_transitions(&exp["live_transitions"]), expected_transitions(&exp["transitions"]));

        // Kalibracje
        let cals = exp["calibrations"].as_array().unwrap();
        assert!(!cals.is_empty());
        assert_eq!(trace.calibrations.len(), cals.len(), "{name}: liczba kalibracji");
        for (a, e) in trace.calibrations.iter().zip(cals) {
            let p = &a.detectors["presence"];
            assert_eq!(p["window"], e["window"], "{name}: window");
            assert_eq!(p["step"], e["step"], "{name}: step");
            assert_eq!(p["n_frames"], e["n_packets"], "{name}: n_packets");
            let active: i64 =
                a.filters["subcarrier_mask"]["mask"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).sum();
            assert_eq!(active, e["active_subcarriers"].as_i64().unwrap(), "{name}: active_subcarriers");
            for key in ["packets_per_s", "motion_threshold", "deviation_threshold"] {
                approx(p[key].as_f64().unwrap(), e[key].as_f64().unwrap(), &format!("{name}: {key}"));
            }
        }

        // Progi policzone na zywo (MARK KALIBRACJA_KONIEC) == progi z odtworzenia
        let live: Vec<&Value> = trace
            .recorded_marks
            .iter()
            .filter(|(_, n, d)| n == formats::MARK_CALIBRATION_END && d.is_some())
            .map(|(_, _, d)| d.as_ref().unwrap())
            .collect();
        assert_eq!(live.len(), trace.calibrations.len(), "{name}: live calibrations");
        for (l, rep) in live.iter().zip(&trace.calibrations) {
            let p = &rep.detectors["presence"];
            assert_eq!(l["okno"], p["window"]);
            approx(l["prog_ruchu"].as_f64().unwrap(), p["motion_threshold"].as_f64().unwrap(), "prog_ruchu");
            approx(l["prog_odchylenia"].as_f64().unwrap(), p["deviation_threshold"].as_f64().unwrap(), "prog_odchylenia");
            approx(l["pakiety_na_s"].as_f64().unwrap(), p["packets_per_s"].as_f64().unwrap(), "pakiety_na_s");
        }

        // Liczba pakietow i czas trwania
        assert_eq!(trace.samples.len() as i64, exp["n_csi_packets"].as_i64().unwrap(), "{name}: n_csi_packets");
        let duration = result.entries.last().unwrap().time - result.entries.first().unwrap().time;
        approx(duration, exp["duration_s"].as_f64().unwrap(), "duration_s");
        assert!(trace.calibration_errors.is_empty(), "{name}: {:?}", trace.calibration_errors);
    }
}

#[test]
fn golden_is_meaningful() {
    for name in NAMES {
        let exp = expected(name);
        let n = exp["transitions"].as_array().unwrap().len();
        if name == "empty" {
            assert_eq!(n, 0);
        } else {
            assert!(n >= 4);
        }
    }
}
