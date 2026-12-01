//! Testy jednostkowe (port tests/test_filters.py, test_presence.py,
//! test_formats.py, test_calibration_format.py, test_config.py,
//! test_events.py, test_simulator.py).

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use rand::{Rng, SeedableRng};
use rand_distr::{Distribution, Normal};
use rand_pcg::Pcg64;
use serde_json::{json, Value};
use wifi_sensing::config::{self, load_config, merge_value, read_toml, Config, ComponentKind};
use wifi_sensing::detectors::presence::{compute_features, robust_spread};
use wifi_sensing::events::{
    AlarmSink, BusContext, CalibrationFileSink, ConsoleSink, EventBus, JsonEventSink, RecordingMarkSink, Sink, Trace,
};
use wifi_sensing::filters::{block_sizes, build_filter, normalize, AgcNormalization, Filter, SubcarrierMask};
use wifi_sensing::formats::{self, RecordingWriter};
use wifi_sensing::model::{CalibrationContext, Command, EntryKind, Event, EventData, Frame, State};
use wifi_sensing::simulator::{parse_scenario, SyntheticCsi, SyntheticLineStream, EMPTY, MOTION};
use wifi_sensing::sources::{Poll, SimulatorParams, SimulatorSource, Source};

const T: f64 = 1_796_000_000.25;

fn frame(amplitudes: &[f64]) -> Frame {
    Frame::new(0.0, Arc::from("test"), 0, vec![0; 2 * amplitudes.len()], amplitudes.to_vec())
}

fn ctx(n: usize, min_frames: usize) -> CalibrationContext {
    CalibrationContext { collect_from: 0.0, end: 1.0, duration_s: 1.0, n_frames: n, rate: n as f64, min_frames }
}

fn collect_log() -> (wifi_sensing::Log, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let l = logs.clone();
    (Arc::new(move |m: &str| l.lock().unwrap().push(m.to_string())), logs)
}

// ------------------------------------------------------------------ filtry

#[test]
fn mask_learns_dominant_length_and_active_subcarriers() {
    let mut rng = Pcg64::seed_from_u64(0);
    let mut frames = Vec::new();
    for i in 0..50 {
        let mut a: Vec<f64> = (0..8).map(|_| rng.gen_range(5.0..10.0)).collect();
        a[0] = 0.0;
        a[7] = 0.0;
        if i < 4 {
            a[3] = 0.0; // 8% zer -> wciaz aktywna
        }
        if i < 6 {
            a[4] = 0.0; // 12% zer -> nieaktywna
        }
        frames.push(frame(&a));
    }
    for _ in 0..10 {
        let a: Vec<f64> = (0..3).map(|_| rng.gen_range(1.0..2.0)).collect();
        frames.push(frame(&a));
    }
    let mut f = SubcarrierMask::default();
    let section = f.calibrate(&frames, &ctx(frames.len(), 0)).unwrap();
    assert_eq!(section["length"], 8);
    assert_eq!(section["mask"], json!([0, 0, 1, 1, 0, 1, 1, 0]));
    assert!(f.blocks.is_empty());
    let out = f.apply(&frames[10]).unwrap();
    let mask = f.mask.clone().unwrap();
    let expected: Vec<f64> = frames[10].amplitudes.iter().zip(&mask).filter(|(_, m)| **m).map(|(a, _)| *a).collect();
    assert_eq!(*out.amplitudes, expected);
    assert!(f.apply(frames.last().unwrap()).is_none());
    assert_eq!(f.rejected, 1);
}

#[test]
fn mask_errors_keep_order_and_messages() {
    let zeros: Vec<Frame> = (0..5).map(|_| frame(&[0.0; 8])).collect();
    let e = SubcarrierMask::default().calibrate(&zeros, &ctx(5, 30)).unwrap_err();
    assert!(e.starts_with("Za malo pakietow do kalibracji (5, potrzeba co najmniej 30)"), "{e}");
    let e = SubcarrierMask::default().calibrate(&zeros, &ctx(5, 3)).unwrap_err();
    assert!(e.contains("Za malo aktywnych podnosnych"));
    let e = SubcarrierMask::default().calibrate(&[], &ctx(0, 0)).unwrap_err();
    assert!(e.contains("Brak pakietow"));
}

#[test]
fn mask_round_trip_and_reset() {
    let mut f = SubcarrierMask::default();
    f.load_calibration(&json!({"length": 4, "mask": [0, 1, 1, 0]})).unwrap();
    assert!(f.calibrated());
    assert_eq!(f.calibration_dict(), json!({"length": 4, "mask": [0, 1, 1, 0]}));
    assert_eq!(*f.apply(&frame(&[1.0, 2.0, 3.0, 4.0])).unwrap().amplitudes, vec![2.0, 3.0]);
    f.reset();
    assert!(!f.calibrated());
    assert!(f.load_calibration(&json!({"length": 5, "mask": [0, 1, 1, 0]})).is_err());
    let e = f.load_calibration(&json!({})).unwrap_err();
    assert_eq!(e, "w kalibracji brakuje klucza 'length'");
}

#[test]
fn agc_normalization() {
    let mut f = AgcNormalization;
    let out = f.apply(&frame(&[1.0, 2.0, 3.0])).unwrap();
    assert_eq!(*out.amplitudes, vec![0.5, 1.0, 1.5]);
    assert!(f.apply(&frame(&[0.0, 0.0])).is_none());
    assert!(normalize(&[0.0], &[]).is_none());
    assert_eq!(f.calibrate(&[frame(&[1.0])], &ctx(1, 0)).unwrap(), json!({}));
}

#[test]
fn filter_keeps_frame_metadata() {
    let mut src = Frame::new(12.5, Arc::from("serial:X"), 777, vec![3, 4], vec![5.0]);
    src.blocks = Arc::new(vec![1]);
    let out = AgcNormalization.apply(&src).unwrap();
    assert_eq!((out.time, &*out.source, out.esp_ms, &*out.blocks), (12.5, "serial:X", 777, &vec![1usize]));
    assert!(Arc::ptr_eq(&out.values, &src.values));
}

fn esp32_frames(n: usize, rng: &mut Pcg64, scale_ht: impl Fn(usize) -> f64) -> Vec<Frame> {
    let mut profile: Vec<f64> = (0..128).map(|_| rng.gen_range(10.0..40.0)).collect();
    let mut zero = vec![0, 1, 32, 64, 96];
    zero.extend(27..38);
    zero.extend(64 + 29..64 + 36);
    for z in zero {
        profile[z] = 0.0;
    }
    let jitter = Normal::new(1.0, 0.01).unwrap();
    (0..n)
        .map(|i| {
            let gain = rng.gen_range(0.8..1.2);
            let mut a: Vec<f64> = profile.iter().map(|p| p * jitter.sample(rng) * gain).collect();
            for x in a.iter_mut().skip(64) {
                *x *= scale_ht(i);
            }
            frame(&a)
        })
        .collect()
}

#[test]
fn mask_splits_esp32_frame_into_ltf_blocks() {
    let mut rng = Pcg64::seed_from_u64(3);
    let frames = esp32_frames(40, &mut rng, |_| 1.0);
    let mut f = SubcarrierMask::default();
    f.calibrate(&frames, &ctx(40, 0)).unwrap();
    let mask = f.mask.clone().unwrap();
    let lltf = mask[..64].iter().filter(|m| **m).count();
    let ht = mask[64..].iter().filter(|m| **m).count();
    assert_eq!(f.blocks, vec![lltf, ht]);
    assert!(lltf > 0 && ht > 0);
    assert_eq!(*f.apply(&frames[0]).unwrap().blocks, vec![lltf, ht]);
    assert!(f.describe().contains("pola LTF"));
    let mut g = SubcarrierMask::default();
    g.load_calibration(&f.calibration_dict()).unwrap();
    assert_eq!(g.blocks, f.blocks);
    g.reset();
    assert!(g.blocks.is_empty());
}

#[test]
fn block_sizes_per_ltf_field() {
    assert!(block_sizes(&[true; 64]).is_empty());
    assert!(block_sizes(&[true; 100]).is_empty());
    let mut m = vec![false; 192];
    m[2..10].iter_mut().for_each(|x| *x = true);
    m[70..75].iter_mut().for_each(|x| *x = true);
    m[130] = true;
    assert_eq!(block_sizes(&m), vec![8, 5, 1]);
    m[70..75].iter_mut().for_each(|x| *x = false);
    assert_eq!(block_sizes(&m), vec![8, 1]);
    m[130] = false;
    assert!(block_sizes(&m).is_empty());
}

#[test]
fn normalization_per_block_removes_ltf_scale_jumps() {
    let mut rng = Pcg64::seed_from_u64(4);
    let frames = esp32_frames(60, &mut rng, |i| if i % 3 == 0 { 0.5 } else { 1.0 });
    let mut mask = SubcarrierMask::default();
    mask.calibrate(&frames, &ctx(60, 0)).unwrap();
    let a = mask.blocks[0];
    let out: Vec<Vec<f64>> =
        frames.iter().map(|f| AgcNormalization.apply(&mask.apply(f).unwrap()).unwrap().amplitudes.to_vec()).collect();
    for row in &out {
        let m1: f64 = row[..a].iter().sum::<f64>() / a as f64;
        let m2: f64 = row[a..].iter().sum::<f64>() / (row.len() - a) as f64;
        assert!((m1 - 1.0).abs() < 1e-9 && (m2 - 1.0).abs() < 1e-9);
    }
    let diff = |rows: &[Vec<f64>]| {
        let n = rows[0].len();
        let mean_of = |sel: Vec<&Vec<f64>>| -> Vec<f64> {
            (0..n).map(|j| sel.iter().map(|r| r[j]).sum::<f64>() / sel.len() as f64).collect()
        };
        let jumped = mean_of(rows.iter().step_by(3).collect());
        let normal = mean_of(rows.iter().skip(1).step_by(3).collect());
        jumped.iter().zip(&normal).map(|(x, y)| (x - y).abs()).fold(0.0, f64::max)
    };
    assert!(diff(&out) < 0.05);
    let whole: Vec<Vec<f64>> =
        frames.iter().map(|f| normalize(&mask.apply(f).unwrap().amplitudes, &[]).unwrap()).collect();
    assert!(diff(&whole) > 0.1);
}

#[test]
fn normalize_single_block_is_plain_mean_division() {
    let a = [1.0, 2.0, 3.0, 6.0];
    let plain: Vec<f64> = a.iter().map(|x| x / 3.0).collect();
    assert_eq!(normalize(&a, &[]).unwrap(), plain);
    assert_eq!(normalize(&a, &[4]).unwrap(), plain);
    assert_eq!(normalize(&a, &[1, 2]).unwrap(), plain);
    let two = normalize(&a, &[2, 2]).unwrap();
    for (x, e) in two.iter().zip([2.0 / 3.0, 4.0 / 3.0, 2.0 / 3.0, 4.0 / 3.0]) {
        assert!((x - e).abs() < 1e-12);
    }
    assert!(normalize(&[1.0, 2.0, 0.0, 0.0], &[2, 2]).is_none());
    assert!(normalize(&[], &[]).is_none());
}

#[test]
fn filter_registry() {
    let f = build_filter("subcarrier_mask", json!({"active_fraction": 0.8}).as_object().unwrap()).unwrap();
    assert_eq!(f.params()["active_fraction"], 0.8);
    let e = build_filter("nie_ma", &Default::default()).err().unwrap();
    assert!(e.contains("nieznany filtr"));
}

// ------------------------------------------------------------- obecnosc

#[test]
fn robust_spread_matches_std_for_gaussian_noise() {
    let mut rng = Pcg64::seed_from_u64(0);
    let noise = Normal::new(0.0, 0.05).unwrap();
    let rows: Vec<Vec<f64>> = (0..4000).map(|_| (0..3).map(|_| 1.0 + noise.sample(&mut rng)).collect()).collect();
    let refs: Vec<&[f64]> = rows.iter().map(|r| r.as_slice()).collect();
    for s in robust_spread(&refs) {
        assert!((s - 0.05).abs() < 0.05 * 0.05, "{s}");
    }
}

#[test]
fn single_outlier_packet_does_not_look_like_motion() {
    let mut rng = Pcg64::seed_from_u64(1);
    let noise = Normal::new(0.0, 0.01).unwrap();
    let quiet: Vec<Vec<f64>> = (0..10).map(|_| (0..40).map(|_| 1.0 + noise.sample(&mut rng)).collect()).collect();
    let mut glitch = quiet.clone();
    glitch[4].iter_mut().for_each(|x| *x *= 1.6);
    let profile = vec![1.0; 40];
    let std = vec![0.01; 40];
    let q: Vec<&[f64]> = quiet.iter().map(|r| r.as_slice()).collect();
    let g: Vec<&[f64]> = glitch.iter().map(|r| r.as_slice()).collect();
    let (m_quiet, _) = compute_features(&q, &profile, &std);
    let (m_glitch, _) = compute_features(&g, &profile, &std);
    assert!(m_glitch < 1.5 * m_quiet);
}

#[test]
fn sustained_change_is_motion() {
    let moving: Vec<Vec<f64>> = (0..10)
        .map(|i| {
            let t = i as f64 / 10.0;
            (0..40).map(|j| 1.0 + 0.15 * (2.0 * std::f64::consts::PI * 1.3 * t + j as f64).sin()).collect()
        })
        .collect();
    let still = vec![vec![1.0; 40]; 10];
    let profile = vec![1.0; 40];
    let std = vec![0.01; 40];
    let m: Vec<&[f64]> = moving.iter().map(|r| r.as_slice()).collect();
    let s: Vec<&[f64]> = still.iter().map(|r| r.as_slice()).collect();
    assert!(compute_features(&m, &profile, &std).0 > 0.05);
    assert_eq!(compute_features(&s, &profile, &std).0, 0.0);
}

// ---------------------------------------------------------------- formaty

#[test]
fn parse_csi_lines() {
    let (ms, raw, amp) = formats::parse_csi_line("CSI,1234,3,4,0,0,-5,12").unwrap();
    assert_eq!((ms, raw), (1234, vec![3, 4, 0, 0, -5, 12]));
    assert_eq!(amp, vec![5.0, 0.0, 13.0]);
    let values: Vec<i64> = (0..128).map(|i| (i % 21) - 10).collect();
    let line = format!("CSI,99,{}", values.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","));
    let (_, raw, amp) = formats::parse_csi_line(&line).unwrap();
    assert_eq!(raw, values);
    assert_eq!(amp.len(), 64);
    assert_eq!(amp[0], ((values[0] * values[0] + values[1] * values[1]) as f64).sqrt());
    let (_, raw, amp) = formats::parse_csi_line("CSI,1,3,4,7").unwrap();
    assert_eq!((raw, amp), (vec![3, 4, 7], vec![5.0]));
    for bad in ["", "CSI", "CSI,1234", "RSSI,1234,-40", "12,-4,7,3", "CSI,abc,1,2", "CSI,1,2,x3,4", "CSI,1,"] {
        assert!(formats::parse_csi_line(bad).is_err(), "{bad}");
    }
    assert_eq!(formats::parse_rssi_line("RSSI,1,-40"), Some(-40));
    assert_eq!(formats::parse_rssi_line("RSSI,1"), None);
}

#[test]
fn recording_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub").join("r.tsv");
    let w = RecordingWriter::create(&path, &json!({"opis": "zażółć", "x": 1}), Some("PUSTO")).unwrap();
    w.write_raw("CSI,1,2,3", Some(100.5));
    w.write_raw("RSSI,1,-40", Some(100.6));
    w.set_label("OBECNOSC_RUCH", Some(101.0));
    w.mark("KALIBRACJA_START", None, Some(102.0));
    w.mark("STAN", Some(&json!({"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH", "wynik_ruchu": 1.5})), Some(103.25));
    w.close();
    w.write_raw("po zamknieciu", Some(104.0));
    assert_eq!(w.lines_written(), 6);
    let (meta, entries) = formats::read_recording(&path).unwrap();
    assert_eq!(Value::Object(meta), json!({"opis": "zażółć", "x": 1}));
    assert_eq!((entries[0].kind.clone(), entries[0].payload.as_str()), (EntryKind::Label, "PUSTO"));
    let rest: Vec<(f64, EntryKind, String)> = entries[1..].iter().map(|e| (e.time, e.kind.clone(), e.payload.clone())).collect();
    assert_eq!(rest, vec![
        (100.5, EntryKind::Raw, "CSI,1,2,3".into()),
        (100.6, EntryKind::Raw, "RSSI,1,-40".into()),
        (101.0, EntryKind::Label, "OBECNOSC_RUCH".into()),
        (102.0, EntryKind::Mark, "KALIBRACJA_START".into()),
        (103.25, EntryKind::Mark, r#"STAN {"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH", "wynik_ruchu": 1.5}"#.into()),
    ]);
    let (name, data) = formats::split_mark(&entries.last().unwrap().payload);
    assert_eq!((name.as_str(), data.unwrap()["stan"].as_str()), ("STAN", Some("OBECNOSC_RUCH")));
    assert_eq!(formats::split_mark("KALIBRACJA_START"), ("KALIBRACJA_START".to_string(), None));
}

#[test]
fn recording_header_time_format_and_sanitizing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.tsv");
    let w = RecordingWriter::create(&path, &json!({}), None).unwrap();
    w.write_raw("CSI,1,2,3", Some(1733059200.123456));
    w.write_raw("a\tb\r\nc\nd", Some(1.0));
    w.close();
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "# WIFI-CSI-NAGRANIE v1");
    assert_eq!(lines[1], "# {}");
    assert_eq!(lines[2], "1733059200.123456\tRAW\tCSI,1,2,3");
    let (_, entries) = formats::read_recording(&path).unwrap();
    assert_eq!(entries[1].payload, "a b  c d");
}

#[test]
fn recording_reader_skips_damaged_lines_and_rejects_foreign_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.tsv");
    std::fs::write(
        &path,
        "# WIFI-CSI-NAGRANIE v1\n# {\"a\": 1}\n\n1.000000\tRAW\tCSI,1,2,3\nuszkodzona linia bez tabulatorow\n\
         abc\tRAW\tzly czas\n# {niepoprawny json\n2.000000\tLABEL\tPUSTO\n",
    )
    .unwrap();
    let (meta, entries) = formats::read_recording(&path).unwrap();
    assert_eq!(Value::Object(meta), json!({"a": 1}));
    assert_eq!(entries.len(), 2);
    assert_eq!((entries[0].time, entries[1].kind.clone()), (1.0, EntryKind::Label));
    let foreign = dir.path().join("x.tsv");
    std::fs::write(&foreign, "czas\ttyp\ttresc\n").unwrap();
    assert!(formats::read_recording(&foreign).is_err());
}

#[test]
fn now_and_round6() {
    let t = formats::now();
    assert_eq!(formats::round6(t), t);
    assert_eq!(formats::round6(1.0000004), 1.0);
    assert_eq!(format!("{:.6}", formats::round6(1796149557.5366994)), "1796149557.536699");
}

// ------------------------------------------------------- plik kalibracji

#[test]
fn calibration_format_checks() {
    let cal = common::calibration_example();
    let value = serde_json::to_value(&cal).unwrap();
    assert_eq!(formats::normalize_calibration(&value).unwrap(), cal);
    assert!(formats::normalize_calibration(&json!({"a": 1})).is_err());
    assert!(formats::normalize_calibration(&Value::Null).is_err());
    assert!(formats::normalize_calibration(&json!({"dlugosc": 4, "maska": [0, 1, 1, 0]})).is_err());
    for version in [json!(2), Value::Null, json!(4)] {
        let mut old = value.clone();
        old["version"] = version;
        let e = formats::normalize_calibration(&old).unwrap_err();
        assert!(e.contains("skalibruj od nowa"), "{e}");
    }
    let dir = tempfile::tempdir().unwrap();
    let path = formats::write_calibration(&dir.path().join("k").join("kal.json"), &cal).unwrap();
    assert_eq!(formats::read_calibration(&path).unwrap(), cal);
}

#[test]
fn commands_become_entries() {
    let e = formats::entry_for_command(&Command::SetLabel("PUSTO".into()), 5.0);
    assert_eq!((e.time, e.kind, e.payload.as_str()), (5.0, EntryKind::Label, "PUSTO"));
    let e = formats::entry_for_command(&Command::StartCalibration, 5.0);
    assert_eq!((e.kind, e.payload.as_str()), (EntryKind::Mark, "KALIBRACJA_START"));
    let cal = common::calibration_example();
    let e = formats::entry_for_command(&Command::LoadCalibration { data: cal.clone(), path: Some("k.json".into()) }, 5.0);
    let (name, data) = formats::split_mark(&e.payload);
    assert_eq!(name, "KALIBRACJA_WCZYTANA");
    let data = data.unwrap();
    assert_eq!(data["plik"], "k.json");
    assert_eq!(formats::normalize_calibration(&data["kalibracja"]).unwrap(), cal);
}

// ----------------------------------------------------------- konfiguracja

fn repo_default_toml() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/default.toml")
}

#[test]
fn default_toml_matches_code_defaults() {
    let mut from_file = Config::default();
    merge_value(&mut from_file, &read_toml(&repo_default_toml()).unwrap(), true).unwrap();
    assert_eq!(from_file, Config::default());
    assert_eq!(load_config(None, &[], true).unwrap(), Config::default());
}

#[test]
fn user_file_and_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("moje.toml");
    std::fs::write(
        &user,
        "[serial]\nport = \"COM7\"\n[calibration]\nduration_s = 25\n[detectors.presence]\nmargin = 2.0\nwindow_s = 2.0\n",
    )
    .unwrap();
    let cfg = load_config(
        Some(&user),
        &[
            ("detectors.presence.window_s", Some(json!(3.0))),
            ("calibration.delay_s", None),
            ("serial.baudrate", Some(json!(921600))),
        ],
        true,
    )
    .unwrap();
    assert_eq!(cfg.serial.port.as_deref(), Some("COM7"));
    assert_eq!(cfg.serial.baudrate, 921600);
    assert_eq!(cfg.calibration.duration_s, 25.0);
    assert_eq!(cfg.calibration.delay_s, 10.0);
    assert_eq!(
        Value::Object(cfg.component_params(ComponentKind::Detectors, "presence")),
        json!({"window_s": 3.0, "margin": 2.0, "percentile": 99.0, "confirmations": 3})
    );
    let names: Vec<&str> = config::build_filters(&cfg).unwrap().iter().map(|f| f.name()).collect();
    assert_eq!(names, ["subcarrier_mask", "agc_normalization"]);
    let det = config::build_detectors(&cfg).unwrap();
    assert_eq!(det[0].params()["window_s"], 3.0);
    assert_eq!(det[0].params()["margin"], 2.0);
}

#[test]
fn bad_config_is_reported() {
    let cases = [
        ("[nieznane]\na = 1\n", "nieznana sekcja"),
        ("[serial]\nportt = 'x'\n", "nieznany klucz"),
        ("[calibration]\nduration_s = 'dlugo'\n", "oczekiwano liczby"),
        ("[filters]\nchain = ['nie_ma']\n", "nieznany filtr"),
        ("[detectors]\nenabled = ['nie_ma']\n", "nieznany detektor"),
        ("[recording]\nlabel = 'COS'\n", "recording.label"),
        ("[serial\n", "TOML"),
    ];
    let dir = tempfile::tempdir().unwrap();
    for (text, message) in cases {
        let path = dir.path().join("zly.toml");
        std::fs::write(&path, text).unwrap();
        let e = load_config(Some(&path), &[], true).unwrap_err();
        assert!(e.0.contains(message), "{text:?}: {e}");
    }
}

#[test]
fn metadata_config_round_trip() {
    assert_eq!(config::config_from_metadata(&serde_json::Map::new()), Config::default());
    let meta = json!({"opis": "cos", "config": null});
    assert_eq!(config::config_from_metadata(meta.as_object().unwrap()), Config::default());
    let mut cfg = Config::default();
    cfg.calibration.duration_s = 12.5;
    cfg.detectors.params.get_mut("presence").unwrap().insert("margin".into(), json!(1.75));
    cfg.simulator.scenario = vec![(0.0, "PUSTO".into()), (5.5, "OBECNOSC_RUCH".into())];
    let meta = json!({"config": cfg.to_value()});
    assert_eq!(config::config_from_metadata(meta.as_object().unwrap()), cfg);
    let d = Config::default().to_value();
    assert_eq!(d["filters"]["chain"], json!(["subcarrier_mask", "agc_normalization"]));
    assert_eq!(d["filters"]["subcarrier_mask"], json!({"active_fraction": 0.9}));
    assert_eq!(d["detectors"]["presence"]["window_s"], json!(1.0));
    assert_eq!(d["simulator"]["scenario"][1], json!([45, "OBECNOSC_RUCH"]));
    let keys: Vec<&String> = d.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["serial", "calibration", "filters", "detectors", "output", "recording", "simulator"]);
}

// --------------------------------------------------------------- zdarzenia

fn state_event(prev: State, new: State, sender: &str) -> Event {
    Event::new(T, sender, EventData::StateChange {
        previous: prev,
        state: new,
        motion_score: 2.5,
        deviation_score: 0.5,
        window: 3,
    })
}

fn calibration_event() -> Event {
    let cal = formats::normalize_calibration(&json!({
        "format": formats::CALIBRATION_FORMAT, "version": formats::CALIBRATION_VERSION,
        "context": {"n_frames": 201, "rate": 10.05},
        "filters": {"subcarrier_mask": {"length": 4, "mask": [0, 1, 1, 0]}},
        "detectors": {"presence": {"motion_threshold": 0.03, "deviation_threshold": 0.4, "window": 10}},
    }))
    .unwrap();
    Event::new(T, "pipeline", EventData::CalibrationFinished {
        calibration: cal,
        summary: vec![("presence".into(), "opis".into())],
        file: None,
    })
}

fn send(sink: &mut dyn Sink, mut e: Event) {
    sink.handle(&mut e, &BusContext::empty()).unwrap();
}

#[test]
fn bus_strict_and_tolerant() {
    struct Broken;
    impl Sink for Broken {
        fn handle(&mut self, _: &mut Event, _: &BusContext<'_>) -> Result<(), String> {
            Err("zepsuty".into())
        }
    }
    let strict = std::panic::catch_unwind(|| {
        let mut bus = EventBus::strict();
        bus.subscribe(Box::new(Broken));
        bus.publish(Event::new(1.0, "x", EventData::DeviceLog { line: "a".into() }), &BusContext::empty());
    });
    assert!(strict.is_err());
    let (log, logs) = collect_log();
    let after = Arc::new(Mutex::new(0));
    let a = after.clone();
    let mut tolerant = EventBus::new(false, log);
    tolerant.subscribe(Box::new(Broken));
    tolerant.subscribe(Box::new(move |_: &mut Event| *a.lock().unwrap() += 1));
    tolerant.publish(Event::new(1.0, "x", EventData::DeviceLog { line: "a".into() }), &BusContext::empty());
    assert_eq!(*after.lock().unwrap(), 1);
    assert!(logs.lock().unwrap()[0].contains("zepsuty"));
}

#[test]
fn alarm_and_console_messages() {
    let (log, logs) = collect_log();
    let mut alarm = AlarmSink::new(log);
    send(&mut alarm, state_event(State::Empty, State::Motion, "presence"));
    send(&mut alarm, state_event(State::Empty, State::Static, "presence"));
    send(&mut alarm, state_event(State::Motion, State::Empty, "presence"));
    send(&mut alarm, state_event(State::Motion, State::Static, "presence"));
    let l = logs.lock().unwrap().clone();
    assert_eq!(l.len(), 2);
    assert!(l.iter().all(|x| x.starts_with("[ALARM")));

    let (log, logs) = collect_log();
    let mut console = ConsoleSink::new(log);
    send(&mut console, state_event(State::Empty, State::Motion, "presence")); // alarm -> AlarmSink
    send(&mut console, state_event(State::Motion, State::Empty, "presence"));
    send(&mut console, Event::new(T, "pipeline", EventData::Label {
        label: "PUSTO".into(), previous: None, changed: true, recorded: false }));
    send(&mut console, Event::new(T, "pipeline", EventData::CalibrationFailed { reason: "zle".into(), load: false }));
    send(&mut console, Event::new(T, "pipeline", EventData::CalibrationStarted {
        delay_s: 2.0, duration_s: 20.0, collect_from: 0.0, excluded_until: 0.0, ignored: false }));
    send(&mut console, Event::new(T, "pipeline", EventData::DeviceLog { line: "boot".into() }));
    send(&mut console, Event::new(T, "pipeline", EventData::SerialLag { lag_s: 3.27, active: true }));
    send(&mut console, Event::new(T, "pipeline", EventData::SerialLag { lag_s: 0.1, active: false }));
    let l = logs.lock().unwrap().clone();
    assert!(l[0].starts_with("[OBECNOSC ") && l[0].contains("OBECNOSC_RUCH -> PUSTO"), "{}", l[0]);
    assert!(l[1].contains("nagrywanie wylaczone"));
    assert_eq!(l[2], "[BLAD KALIBRACJI] zle");
    assert!(l[4].contains("Za 2 s rozpocznie sie 20-sekundowy"));
    assert_eq!(l[5], "[ESP32] boot");
    assert!(l[6].starts_with("[UWAGA] Program nie nadaza") && l[6].contains("3.3 s"));
    assert_eq!(l[7], "[OK] Opoznienie odbioru wrocilo do normy (0.1 s)");
}

#[test]
fn json_event_file() {
    let dir = tempfile::tempdir().unwrap();
    let frames: VecDeque<Frame> = (0..5)
        .map(|i| Frame::new(T - i as f64, Arc::from("x"), 123, (0..8).collect(), vec![0.0, 3.0, 3.0, 3.0]))
        .collect();
    let (log, _) = collect_log();
    let mut sink = JsonEventSink::new(dir.path().join("zdarzenia"), log);
    let ctx = BusContext { recent_frames: &frames, label: Some("OBECNOSC_RUCH") };
    sink.handle(&mut state_event(State::Empty, State::Motion, "presence"), &ctx).unwrap();
    sink.handle(&mut Event::new(T, "pipeline", EventData::DeviceLog { line: "x".into() }), &ctx).unwrap();
    let files: Vec<_> = std::fs::read_dir(dir.path().join("zdarzenia")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 1);
    assert!(files[0].file_name().unwrap().to_string_lossy().starts_with("event_obecnosc_obecnosc_ruch_"));
    let record: Value = serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
    assert_eq!(record["event_type"], "obecnosc_obecnosc_ruch");
    assert_eq!(record["previous_state"], "PUSTO");
    assert_eq!(record["label"], "OBECNOSC_RUCH");
    assert_eq!(record["motion_score"], 2.5);
    assert_eq!(record["data"].as_array().unwrap().len(), 3);
    assert_eq!(record["data"][0]["mean_amplitude"], 3.0);
    assert_eq!(record["data"][0]["timestamp"], 123);
}

#[test]
fn calibration_file_and_marks() {
    let dir = tempfile::tempdir().unwrap();
    let rec_path = dir.path().join("r.tsv");
    let recorder = Arc::new(RecordingWriter::create(&rec_path, &json!({}), None).unwrap());
    let mut bus = EventBus::strict();
    bus.subscribe(Box::new(CalibrationFileSink::new(dir.path().join("kalibracje"))));
    bus.subscribe(Box::new(RecordingMarkSink::new(Arc::new(Mutex::new(Some(recorder.clone()))))));
    let saved = Arc::new(Mutex::new(None));
    let s = saved.clone();
    bus.subscribe(Box::new(move |e: &mut Event| {
        if let EventData::CalibrationFinished { file, calibration, .. } = &e.data {
            *s.lock().unwrap() = Some((file.clone().unwrap(), calibration.clone()));
        }
    }));
    let ctx = BusContext::empty();
    bus.publish(calibration_event(), &ctx);
    bus.publish(state_event(State::Empty, State::Motion, "presence"), &ctx);
    bus.publish(Event::new(T, "pipeline", EventData::CalibrationFailed { reason: "zle".into(), load: false }), &ctx);
    bus.publish(Event::new(T, "inny", EventData::Custom { kind: "zdarzenie".into(), data: json!({"score": 1.0}) }), &ctx);
    bus.publish(Event::new(T, "pipeline", EventData::DeviceLog { line: "x".into() }), &ctx);
    recorder.close();
    let (file, cal) = saved.lock().unwrap().clone().unwrap();
    assert_eq!(formats::read_calibration(std::path::Path::new(&file)).unwrap(), cal);
    let (_, entries) = formats::read_recording(&rec_path).unwrap();
    let marks: Vec<(String, Option<Value>)> = entries.iter().map(|e| formats::split_mark(&e.payload)).collect();
    assert_eq!(marks.len(), 4);
    assert_eq!(marks[0], ("KALIBRACJA_KONIEC".into(), Some(json!({"plik": file, "prog_ruchu": 0.03,
        "prog_odchylenia": 0.4, "okno": 10, "pakiety_na_s": 10.05}))));
    assert_eq!(marks[1], ("STAN".into(), Some(json!({"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH",
        "wynik_ruchu": 2.5, "wynik_odchylenia": 0.5}))));
    assert_eq!(marks[2], ("KALIBRACJA_BLAD".into(), Some(json!({"opis": "zle"}))));
    assert_eq!(marks[3].0, "ZDARZENIE");
    assert_eq!(marks[3].1.as_ref().unwrap()["nadawca"], "inny");
    assert!(entries.iter().all(|e| e.time == T));
}

#[test]
fn trace_collects_events() {
    let mut trace = Trace::new("presence");
    let label = |t, changed| Event::new(t, "pipeline", EventData::Label {
        label: "A".into(), previous: None, changed, recorded: false });
    trace.handle_event(&label(1.0, true));
    trace.handle_event(&label(2.0, false));
    trace.handle_event(&Event::new(3.0, "pipeline", EventData::CalibrationStarted {
        delay_s: 2.0, duration_s: 20.0, collect_from: 5.0, excluded_until: 25.0, ignored: false }));
    trace.handle_event(&calibration_event());
    trace.handle_event(&Event::new(4.0, "pipeline", EventData::CalibrationFailed { reason: "x".into(), load: false }));
    trace.handle_event(&state_event(State::Empty, State::Motion, "presence"));
    trace.handle_event(&state_event(State::Empty, State::Static, "other"));
    trace.handle_event(&Event::new(5.0, "recording", EventData::RecordedMark {
        name: "STAN".into(), data: Some(json!({"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH"})) }));
    assert_eq!(trace.label_changes, vec![(1.0, "A".to_string())]);
    assert_eq!(trace.calibration_intervals, vec![(3.0, 25.0)]);
    assert_eq!(trace.calibrations.len(), 1);
    assert_eq!(trace.calibration_errors, vec!["x".to_string()]);
    assert_eq!(trace.transitions, vec![(T, State::Empty, State::Motion)]);
    assert_eq!(trace.live_transitions(), vec![(5.0, "PUSTO".to_string(), "OBECNOSC_RUCH".to_string())]);
}

// --------------------------------------------------------------- symulator

#[test]
fn simulator_is_deterministic_and_shaped_like_esp32() {
    let scen = common::segments(&[(0.0, EMPTY), (5.0, MOTION)]);
    let lines = |seed| SyntheticLineStream::new(SyntheticCsi::new(&scen, seed, 10.0).unwrap(), true, seed).lines_until(12.0);
    let a = lines(3);
    assert_eq!(a, lines(3));
    assert_ne!(a, lines(4));
    assert_eq!(a[0].1, "12,-4,7,3");
    let csi: Vec<_> = a.iter().filter(|(_, l)| l.starts_with("CSI,")).collect();
    let (ms, values, amps) = formats::parse_csi_line(&csi[0].1).unwrap();
    assert_eq!((ms, values.len(), amps.len()), (0, 128, 64));
    assert!(values.iter().all(|v| (-128..=127).contains(v)));
    assert_eq!(amps[0], 0.0); // podnosne ochronne
    assert!(a.iter().any(|(_, l)| l.starts_with("RSSI,")));
    assert!(a.iter().any(|(_, l)| l.starts_with("[CSI_RECEIVER] STAT")));
    assert!(a.iter().any(|(_, l)| l == "CSI,3700,4,-5,1"));
    assert!(csi.iter().any(|(_, l)| formats::parse_csi_line(l).map(|p| p.2.len() == 192).unwrap_or(false)));
}

#[test]
fn parse_scenario_text() {
    assert_eq!(
        parse_scenario("45:ruch, 0:pusto,60:2").unwrap(),
        vec![(0.0, "PUSTO".into()), (45.0, "OBECNOSC_RUCH".into()), (60.0, "OBECNOSC_BEZ_RUCHU".into())]
    );
    assert!(parse_scenario("0-pusto").is_err());
    assert!(parse_scenario("0:nie_wiem").is_err());
    assert!(parse_scenario(" , ").is_err());
}

fn sim(speed: f64, duration: f64) -> SimulatorSource {
    SimulatorSource::new(SimulatorParams {
        scenario: common::segments(&[(0.0, EMPTY), (2.0, MOTION)]),
        seed: 1,
        packets_per_s: 10.0,
        extras: false,
        labels: true,
        speed,
        duration_s: Some(duration),
        start_time: Some(common::T0),
    })
    .unwrap()
}

fn drain(source: &mut dyn Source) -> Vec<wifi_sensing::model::Entry> {
    let mut out = Vec::new();
    loop {
        match source.poll() {
            Poll::Entry(e) => out.push(e),
            Poll::Idle => {}
            Poll::End => return out,
        }
    }
}

#[test]
fn simulator_source_unpaced_is_deterministic() {
    let a = drain(&mut sim(0.0, 3.0));
    assert_eq!(a, drain(&mut sim(0.0, 3.0)));
    assert_eq!(a.iter().filter(|e| e.kind == EntryKind::Raw).count(), 30);
    let labels: Vec<_> = a.iter().filter(|e| e.kind == EntryKind::Label).map(|e| (e.time, e.payload.clone())).collect();
    assert_eq!(labels, vec![(common::T0, "PUSTO".into()), (common::T0 + 2.0, "OBECNOSC_RUCH".into())]);
    assert_eq!(a[1].time, common::T0);
    let mut s = sim(0.0, 3.0);
    let clock = s.clock();
    let _ = s.poll();
    let _ = s.poll();
    assert_eq!(clock.now(), common::T0);
}

#[test]
fn simulator_source_paced_and_close() {
    let mut s = sim(20.0, 1.0); // 10 pakietow w 1 s symulacji = 0.05 s przy x20
    let start = std::time::Instant::now();
    let n = drain(&mut s).len();
    assert!(n >= 10);
    assert!(start.elapsed().as_secs_f64() > 0.03);
    let mut s = sim(1.0, 100.0);
    let closer = s.closer();
    let _ = s.poll();
    closer.close();
    assert_eq!(s.poll(), Poll::End);
}
