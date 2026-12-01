//! Polecenia evaluate i experiment na nagraniach wzorcowych;
//! port tests/test_evaluation_cli.py.

mod common;

use std::path::Path;

use common::{data_dir, expected, golden};
use serde_json::Value;
use wifi_eval::commands::{run_evaluate_to, run_experiment_command_to};
use wifi_eval::experiments::run_experiment;
use wifi_eval::{count_trace, parse_grid, replay_for_evaluation, summarize, EvalError, EvaluateArgs, ExperimentArgs};

fn evaluate(args: &EvaluateArgs) -> (i32, String) {
    let mut out = Vec::new();
    let code = run_evaluate_to(args, &mut out);
    (code, String::from_utf8(out).unwrap())
}

fn experiment(args: &ExperimentArgs) -> (i32, String) {
    let mut out = Vec::new();
    let code = run_experiment_command_to(args, &mut out);
    (code, String::from_utf8(out).unwrap())
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn key(path: &Path) -> String {
    path.display().to_string()
}

fn args_for(path: &Path) -> EvaluateArgs {
    EvaluateArgs { recordings: vec![key(path)], ..EvaluateArgs::default() }
}

#[test]
fn evaluate_json_keys_and_values() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("wyniki.json");
    let g = golden("enter_exit");
    let (code, text) = evaluate(&EvaluateArgs { json: Some(out.clone()), ..args_for(&g) });
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Zgodnosc z przebiegiem na zywo: TAK"), "{text}");
    let data = read_json(&out);
    let mut keys: Vec<&String> = data.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["recordings", "tolerance_s", "total"]);
    assert!(data["total"].is_null()); // jedno nagranie
    let rec = &data["recordings"][key(&g)];
    let mut rkeys: Vec<&String> = rec.as_object().unwrap().keys().collect();
    rkeys.sort();
    assert_eq!(rkeys, ["description", "live_consistent", "max_lag_s", "params", "params_overridden", "results"]);
    assert_eq!(rec["params_overridden"], false);
    assert_eq!(rec["live_consistent"], true);
    assert!(rec["max_lag_s"].as_f64().unwrap() < 1.0);
    assert!(!text.contains("[UWAGA] Opoznienie odbioru"));
    let e = expected("enter_exit");
    assert_eq!(rec["results"]["accuracy_3class"], e["summary"]["accuracy_3class"]);
    assert_eq!(rec["results"]["entries"], e["summary"]["entries"]);
}

#[test]
fn evaluate_glob_total_and_plot_dir() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("w.json");
    let plots = dir.path().join("wykresy");
    let pattern = data_dir().join("*.tsv").display().to_string();
    let (code, text) = evaluate(&EvaluateArgs {
        recordings: vec![pattern],
        json: Some(out.clone()),
        plot_dir: Some(plots.clone()),
        ..EvaluateArgs::default()
    });
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("RAZEM (3 nagran)"));
    let data = read_json(&out);
    assert_eq!(data["recordings"].as_object().unwrap().len(), 3);
    assert!(data["total"]["samples"].as_u64().unwrap() > 0);
    let svgs: Vec<_> = std::fs::read_dir(&plots)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with("_ocena.svg"))
        .collect();
    assert_eq!(svgs.len(), 3);
    let svg = std::fs::read_to_string(svgs[0].path()).unwrap();
    assert!(svg.starts_with("<svg") && svg.trim_end().ends_with("</svg>"));
}

#[test]
fn evaluate_overrides_mark_params_as_overridden() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("w.json");
    let g = golden("enter_exit");
    let (code, text) = evaluate(&EvaluateArgs { margin: Some(2.5), json: Some(out.clone()), ..args_for(&g) });
    assert_eq!(code, 0);
    assert!(text.contains("NADPISANE") && !text.contains("Zgodnosc z przebiegiem"), "{text}");
    let rec = &read_json(&out)["recordings"][key(&g)];
    assert_eq!(rec["params_overridden"], true);
    assert!(rec["live_consistent"].is_null());
    assert_eq!(rec["params"]["margin"], 2.5);
}

#[test]
fn evaluate_confirmations_override_is_integer() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("w.json");
    let g = golden("enter_exit");
    let (code, _) = evaluate(&EvaluateArgs {
        window: Some(2.0),
        confirmations: Some(4),
        percentile: Some(98.0),
        json: Some(out.clone()),
        ..args_for(&g)
    });
    assert_eq!(code, 0);
    let params = &read_json(&out)["recordings"][key(&g)]["params"];
    assert_eq!(params["confirmations"], 4);
    assert_eq!(params["window_s"], 2.0);
    assert_eq!(params["percentile"], 98.0);
}

#[test]
fn calib_recording_is_an_external_calibration() {
    let r = replay_for_evaluation(&golden("enter_exit"), &[], None, Some(&golden("empty"))).unwrap();
    assert!(r.overridden && r.live_consistent().is_none());
    assert!(r.calibration.is_some() && r.trace.calibration_errors.is_empty());
}

#[test]
fn calibration_file_is_an_external_calibration() {
    let dir = tempfile::tempdir().unwrap();
    let base = wifi_sensing::app::replay_recording(&golden("empty"), None).unwrap();
    let cal = base.pipeline.calibration.clone().expect("kalibracja z nagrania");
    let file = dir.path().join("kalibracja.json");
    wifi_sensing::formats::write_calibration(&file, &cal).unwrap();

    let g = golden("enter_exit");
    let out = dir.path().join("w.json");
    let (code, text) =
        evaluate(&EvaluateArgs { calibration: Some(file.clone()), json: Some(out.clone()), ..args_for(&g) });
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("NADPISANE"));
    let rec = &read_json(&out)["recordings"][key(&g)];
    assert!(rec["live_consistent"].is_null());
    assert!(rec["results"]["samples"].as_u64().unwrap() > 0);

    // obie opcje naraz: blad
    let (code, text) = evaluate(&EvaluateArgs {
        calibration: Some(file),
        calib_recording: Some(golden("empty")),
        ..args_for(&g)
    });
    assert_eq!(code, 2);
    assert!(text.contains("[BLAD]"));
}

#[test]
fn evaluate_warns_about_receive_lag() {
    // nagranie, w ktorym komputer czytal 1.5x wolniej niz ESP32 nadawal
    let dir = tempfile::tempdir().unwrap();
    let text = std::fs::read_to_string(golden("empty")).unwrap();
    let mut t0 = None;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') {
            lines.push(line.to_string());
            continue;
        }
        let (t, rest) = line.split_once('\t').unwrap();
        let t: f64 = t.parse().unwrap();
        let start = *t0.get_or_insert(t);
        lines.push(format!("{:.6}\t{rest}", start + (t - start) * 1.5));
    }
    let rec = dir.path().join("opoznione.tsv");
    std::fs::write(&rec, lines.join("\n") + "\n").unwrap();

    let out = dir.path().join("w.json");
    let (code, text) = evaluate(&EvaluateArgs { json: Some(out.clone()), ..args_for(&rec) });
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("[UWAGA] Opoznienie odbioru do"), "{text}");
    let lag = read_json(&out)["recordings"][key(&rec)]["max_lag_s"].as_f64().unwrap();
    // 0.5 s opoznienia na kazda sekunde nagrania (ok. 84 s)
    assert!(35.0 < lag && lag < 45.0, "{lag}");
}

#[test]
fn evaluate_missing_file_reports_error() {
    let (code, text) = evaluate(&EvaluateArgs { recordings: vec!["nie_ma_takiego.tsv".into()], ..EvaluateArgs::default() });
    assert_eq!(code, 0);
    assert!(text.contains("[BLAD]"));
    let (code, text) = evaluate(&EvaluateArgs { recordings: vec!["nie_ma_*.tsv".into()], ..EvaluateArgs::default() });
    assert_eq!(code, 1);
    assert!(text.contains("Nie znaleziono nagran"));
}

// ------------------------------------------------------------- experiment

#[test]
fn experiment_grid_2x1_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let (md, csv, js) = (dir.path().join("t.md"), dir.path().join("t.csv"), dir.path().join("t.json"));
    let g = golden("enter_exit");
    let (code, text) = experiment(&ExperimentArgs {
        recordings: vec![key(&g)],
        grid: vec!["detectors.presence.margin=1.5,3".into(), "detectors.presence.window_s=1".into()],
        out_md: Some(md.clone()),
        out_csv: Some(csv.clone()),
        json: Some(js.clone()),
        ..ExperimentArgs::default()
    });
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Falszywe alarmy"));
    assert!(text.contains("[1/2] {'detectors.presence.margin': 1.5, 'detectors.presence.window_s': 1}"), "{text}");

    let md_text = std::fs::read_to_string(&md).unwrap();
    let lines: Vec<&str> = md_text.trim().lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("| detectors.presence.margin |"));

    let csv_text = std::fs::read_to_string(&csv).unwrap();
    let rows: Vec<Vec<&str>> = csv_text.trim_end().split("\r\n").map(|l| l.split(',').collect()).collect();
    let header = &rows[0];
    let col = |name: &str| header.iter().position(|h| *h == name).unwrap();
    assert_eq!(rows[1][col("detectors.presence.margin")], "1.5");
    assert_eq!(rows[2][col("detectors.presence.margin")], "3");
    assert_eq!(rows[1][col("false_alarms")], "0");

    let data = read_json(&js);
    let jrows = data["rows"].as_array().unwrap();
    assert_eq!(jrows.len(), 2);
    assert_eq!(jrows[0]["params"]["detectors.presence.window_s"], 1);
    assert!(jrows[0]["params"]["detectors.presence.window_s"].is_i64());
    // wiersz z domyslnymi parametrami = wynik evaluate
    let base = replay_for_evaluation(&g, &[], None, None).unwrap();
    assert_eq!(jrows[0]["summary"], summarize(&count_trace(&base.trace, 3.0)));
}

#[test]
fn experiment_unknown_key_fails_clearly() {
    let g = golden("enter_exit");
    for k in ["detectors.presence.nie_ma", "detectors.nie_ma.x", "nie_ma.x", "detectors.presence"] {
        let grid = parse_grid(&[format!("{k}=1")]).unwrap();
        let result = run_experiment(std::slice::from_ref(&g), &grid, 3.0, None, None, &mut |_| {});
        assert!(matches!(result, Err(EvalError::Config(_))), "{k}: {:?}", result.err());
    }
}

#[test]
fn experiment_cli_unknown_key_returns_error() {
    let (code, text) = experiment(&ExperimentArgs {
        recordings: vec![key(&golden("enter_exit"))],
        grid: vec!["detectors.presence.zly=1,2".into()],
        ..ExperimentArgs::default()
    });
    assert_eq!(code, 2);
    assert!(text.contains("[BLAD]"));
    let (code, _) = experiment(&ExperimentArgs {
        recordings: vec![key(&golden("enter_exit"))],
        grid: vec!["bez_rownosci".into()],
        ..ExperimentArgs::default()
    });
    assert_eq!(code, 2);
}

#[test]
fn experiment_without_grid_is_baseline() {
    let rows = run_experiment(&[golden("enter_exit")], &Vec::new(), 3.0, None, None, &mut |_| {}).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].params.is_empty());
    assert_eq!(rows[0].recordings, 1);
}
