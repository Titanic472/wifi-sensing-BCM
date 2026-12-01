//! Testy mostu potok -> przegladarka (bez serwera), port frontend/tests/test_bridge.py.

mod common;

use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Map, Value};
use wifi_panel::bridge::{describe_event, encode_amplitudes, Bridge};
use wifi_panel::server::encode;
use wifi_sensing::model::{CalibrationFile, Event, EventData, Snapshot, State};

use common::{obs, observation, snapshot, FakeView};

fn bridge(snap: Option<Snapshot>, now: f64) -> (Arc<FakeView>, Bridge) {
    let view = FakeView::new(snap, now);
    (view.clone(), Bridge::new(view, ""))
}

fn seqs(frames: &Value) -> Vec<u64> {
    frames.as_array().unwrap().iter().map(|f| f[0].as_u64().unwrap()).collect()
}

#[test]
fn updates_are_incremental_without_gaps_or_duplicates() {
    let (_, bridge) = bridge(Some(snapshot()), 0.0);
    for i in 0..5 {
        bridge.observe(&obs(100.0 + i as f64 * 0.1));
    }
    let first = bridge.next_update().unwrap();
    assert_eq!(seqs(&first["frames"]), vec![1, 2, 3, 4, 5]);
    assert!(first.get("status").is_some());

    assert!(bridge.next_update().is_none()); // nic nowego

    for i in 5..8 {
        bridge.observe(&obs(100.0 + i as f64 * 0.1));
    }
    let second = bridge.next_update().unwrap();
    assert_eq!(seqs(&second["frames"]), vec![6, 7, 8]);
    assert!(second.get("status").is_none()); // status bez zmian
}

#[test]
fn frame_encoding() {
    let (_, bridge) = bridge(Some(snapshot()), 0.0);
    bridge.observe(&observation(5.0, 1.23456, f64::NAN, State::Motion, true, 8));
    bridge.observe(&observation(5.1, 0.5, 0.4, State::Empty, false, 8));
    let update = bridge.next_update().unwrap();
    let rows = update["frames"].as_array().unwrap();
    assert_eq!(rows[0][0], json!(1));
    assert_eq!(rows[0][1], json!(5.0));
    assert_eq!(rows[0][2], json!(1.235));
    assert_eq!(rows[0][3], Value::Null);
    assert_eq!(rows[0][4], json!(1));
    let amps = base64::engine::general_purpose::STANDARD.decode(rows[0][5].as_str().unwrap()).unwrap();
    assert_eq!(amps, vec![0, 10, 20, 30, 40, 50, 60, 70]);
    // Ramka odrzucona przez filtry nie ma wynikow detektora
    assert_eq!(rows[1][2], Value::Null);
    assert_eq!(rows[1][3], Value::Null);
    assert_eq!(rows[1][4], json!(0));
}

#[test]
fn amplitudes_clipped_to_uint8() {
    let encoded = encode_amplitudes(&[-3.0, 0.4, 0.6, 181.2, 999.0, f64::NAN, 2.5]);
    let raw = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
    assert_eq!(raw, vec![0, 0, 1, 181, 255, 0, 2]);
    assert_eq!(encode_amplitudes(&[]), "");
}

#[test]
fn init_contains_only_recent_window() {
    let view = FakeView::new(Some(snapshot()), 0.0);
    let bridge = Bridge::new(view, "").with_window(30.0);
    for i in 0..100 {
        bridge.observe(&obs(1000.0 + i as f64)); // 1 ramka/s przez 100 s
    }
    let init = bridge.init_message();
    let times: Vec<f64> = init["frames"].as_array().unwrap().iter().map(|f| f[1].as_f64().unwrap()).collect();
    assert_eq!(times[0], 1069.0);
    assert_eq!(*times.last().unwrap(), 1099.0);
    assert_eq!(init["type"], "init");
    assert_eq!(init["config"]["states"], json!({"0": "PUSTO", "1": "OBECNOSC_RUCH", "2": "OBECNOSC_BEZ_RUCHU"}));
    assert_eq!(init["config"]["label_keys"], json!({"0": "PUSTO", "1": "OBECNOSC_RUCH", "2": "OBECNOSC_BEZ_RUCHU"}));
    assert_eq!(init["config"]["window_s"], json!(30.0));
    assert_eq!(init["config"]["detector"], "presence");
    let _: Value = serde_json::from_str(&encode(&init)).unwrap(); // poprawny JSON
}

#[test]
fn init_keeps_last_events() {
    let (_, bridge) = bridge(Some(snapshot()), 0.0);
    for i in 0..150 {
        bridge.on_event(&Event::new(i as f64, "pipeline", EventData::DeviceLog { line: format!("x{i}") }));
    }
    let init = bridge.init_message();
    let events = init["events"].as_array().unwrap();
    assert_eq!(events.len(), 120);
    assert_eq!(events[0]["seq"], json!(31));
    assert_eq!(events[119]["text"], "ESP32: x149");
}

#[test]
fn events_go_to_log_with_levels() {
    let (_, bridge) = bridge(Some(snapshot()), 0.0);
    bridge.on_event(&Event::new(10.0, "presence", EventData::StateChange {
        previous: State::Empty, state: State::Motion, motion_score: 3.0, deviation_score: 0.5, window: 10,
    }));
    bridge.on_event(&Event::new(11.0, "pipeline", EventData::SerialLag { lag_s: 1.7, active: true }));
    bridge.on_event(&Event::new(12.0, "recording", EventData::RecordedMark { name: "x".into(), data: None }));
    let update = bridge.next_update().unwrap();
    let events = update["events"].as_array().unwrap();
    let levels: Vec<(u64, &str)> = events.iter().map(|e| (e["seq"].as_u64().unwrap(), e["level"].as_str().unwrap())).collect();
    assert_eq!(levels, vec![(1, "alarm"), (2, "warn")]);
    assert!(events[0]["text"].as_str().unwrap().contains("Pusto → Ruch"));
    assert_eq!(events[0]["text"], "Alarm: wykryto obecność. Pusto → Ruch (ruch 3.00× progu, odchylenie 0.50× progu)");
    assert_eq!(events[0]["kind"], "state_change");
    assert_eq!(events[0]["t"], json!(10.0));
    assert_eq!(bridge.status()["lag_s"], json!(1.7));
    assert_eq!(bridge.status()["lag_active"], json!(true));
}

#[test]
fn describe_event_texts_match_python() {
    let cases = vec![
        (EventData::CalibrationStarted { delay_s: 10.0, duration_s: 30.0, collect_from: 0.0, excluded_until: 0.0, ignored: false },
         Some(("calib", "Kalibracja: opuść pomieszczenie. Za 10 s zacznie się 30-sekundowy pomiar pustego pokoju."))),
        (EventData::CalibrationStarted { delay_s: 10.0, duration_s: 30.0, collect_from: 0.0, excluded_until: 0.0, ignored: true }, None),
        (EventData::CalibrationFailed { reason: "Za malo".into(), load: false },
         Some(("error", "Kalibracja nieudana: Za malo. Naciśnij K, aby spróbować ponownie."))),
        (EventData::Label { label: "OBECNOSC_BEZ_RUCHU".into(), previous: None, changed: true, recorded: false },
         Some(("label", "Etykieta: Bez ruchu (nagrywanie wyłączone, nie zostanie zapisana)"))),
        (EventData::Label { label: "PUSTO".into(), previous: None, changed: false, recorded: true },
         Some(("label", "Etykieta: Pusto (bez zmiany)"))),
        (EventData::SerialLag { lag_s: 0.24, active: false },
         Some(("ok", "Opóźnienie odbioru wróciło do normy (0.2 s)."))),
        (EventData::ParseError { error: "zla linia".into(), line: "CSI,1".into() },
         Some(("warn", "Błąd parsowania CSI: zla linia"))),
        (EventData::DeviceLog { line: "boot".into() }, Some(("device", "ESP32: boot"))),
    ];
    for (data, expected) in cases {
        let got = describe_event(&Event::new(0.0, "pipeline", data));
        assert_eq!(got.as_ref().map(|(l, t)| (*l, t.as_str())), expected);
    }
    let change = Event::new(0.0, "presence", EventData::StateChange {
        previous: State::Motion, state: State::Empty, motion_score: 0.1, deviation_score: 0.2, window: 10,
    });
    assert_eq!(describe_event(&change).unwrap(), ("state", "Ruch → Pusto (ruch 0.10× progu, odchylenie 0.20× progu)".to_string()));
}

#[test]
fn unusual_event_data_is_serializable() {
    let mut detectors = Map::new();
    detectors.insert("presence".into(), json!({"profile": vec![0.0; 64]}));
    let calibration = CalibrationFile {
        format: "wifi-sensing-kalibracja".into(),
        version: 3,
        created: None,
        context: json!({"n_frames": 300, "rate": 10.0}),
        filters: Map::new(),
        detectors,
        extra: Map::new(),
    };
    let event = Event::new(1.0, "pipeline", EventData::CalibrationFinished {
        calibration, summary: vec![], file: Some("kalibracje/x.json".into()),
    });
    let (level, text) = describe_event(&event).unwrap();
    assert_eq!(level, "ok");
    assert!(text.contains("300 pakietów"), "{text}");
    assert!(text.contains("x.json"));
    assert_eq!(text, "Kalibracja zakończona: 300 pakietów, 10.0 pakietów/s. Wykrywanie aktywne. Zapisano: kalibracje/x.json");
    let (_, bridge) = bridge(Some(snapshot()), 0.0);
    bridge.on_event(&event);
    let _: Value = serde_json::from_str(&encode(&bridge.next_update().unwrap())).unwrap();
}

#[test]
fn status_calibration_progress_uses_backend_clock() {
    let mut snap = snapshot();
    snap.calibrated = false;
    snap.calibration_run = Some((100.0, 110.0, 140.0));
    let (view, bridge) = bridge(Some(snap), 105.0);
    assert_eq!(bridge.status()["calibration"], json!({"phase": "czekam", "remaining": 5, "progress": 0.5}));
    *view.now.lock().unwrap() = 125.0;
    assert_eq!(bridge.status()["calibration"], json!({"phase": "zbieram", "remaining": 15, "progress": 0.5}));
    *view.now.lock().unwrap() = 150.0;
    assert_eq!(bridge.status()["calibration"]["progress"], json!(1.0));
}

#[test]
fn status_without_snapshot() {
    let (_, bridge) = bridge(None, 0.0);
    let status = bridge.status();
    assert_eq!(status["has_data"], json!(false));
    assert_eq!(status["calibrated"], json!(false));
    assert_eq!(status["calibration"], Value::Null);
    assert_eq!(status["n_frames"], json!(0));
    assert_eq!(status["state"], Value::Null);
    assert_eq!(status["rssi"], Value::Null);
    assert_eq!(status["pps"], Value::Null);
}

#[test]
fn status_fields_and_rate() {
    let view = FakeView::new(Some(snapshot()), 0.0);
    let bridge = Bridge::new(view.clone(), "simulator");
    for i in 0..30 {
        bridge.observe(&obs(100.0 + i as f64 * 0.1));
    }
    let update = bridge.next_update().unwrap();
    let status = &update["status"];
    let keys: Vec<&str> = status.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["source", "running", "has_data", "calibrated", "calibration", "recording", "label",
                          "state", "motion", "deviation", "rssi", "n_frames", "pps", "lag_s", "lag_active"]);
    assert_eq!(status["source"], "simulator");
    assert_eq!(status["state"], "PUSTO");
    assert_eq!(status["motion"], json!(0.2));
    assert_eq!(status["deviation"], json!(0.3));
    assert_eq!(status["rssi"], json!(-50));
    assert_eq!(status["pps"], json!(10.0));
    view.running.store(false, std::sync::atomic::Ordering::SeqCst);
    let update = bridge.next_update().unwrap();
    assert_eq!(update["status"]["running"], json!(false));
}
