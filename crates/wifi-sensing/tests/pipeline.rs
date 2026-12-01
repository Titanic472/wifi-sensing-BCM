//! Testy potoku: determinizm, kolejka komend, kalibracja, obserwacje, opoznienie
//! odbioru (port tests/test_pipeline.py) oraz sciezka na zywo z Monitor
//! (port tests/test_live_path.py, bez udawanego portu).

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use serde_json::json;
use wifi_sensing::app::{build_pipeline, recording_metadata, replay_recording, run_monitor, Monitor};
use wifi_sensing::events::{EventBus, RecordingMarkSink, Trace};
use wifi_sensing::formats::{self, round6, RecordingWriter};
use wifi_sensing::model::{CalibrationFile, Command, Entry, EntryKind, Event, EventData, Observation, State};
use wifi_sensing::pipeline::{Pipeline, ReceiveLag};
use wifi_sensing::simulator::{EMPTY, MOTION, STATIC};
use wifi_sensing::sources::{Clock, Closer, Poll, RecordingSource, SimulatorParams, SimulatorSource, Source};

fn pipeline(cfg: &wifi_sensing::config::Config) -> Pipeline {
    build_pipeline(cfg, EventBus::strict(), false, true).unwrap()
}

fn events_of(p: &mut Pipeline) -> Arc<Mutex<Vec<Event>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = events.clone();
    p.bus.subscribe(Box::new(move |ev: &mut Event| e.lock().unwrap().push(ev.clone())));
    events
}

fn reference_calibration(seed: u64) -> CalibrationFile {
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 25.0, seed, true, &[(0.0, Cmd::Calibrate)]);
    p.run(&mut VecSource::new(entries));
    assert!(p.calibrated);
    p.calibration.clone().unwrap()
}

#[test]
fn live_and_replay_are_identical() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = make_cfg(2.0, 20.0);
    let entries = build_entries(&default_segments(), 75.0, 3, true, &[]);
    let mut p = pipeline(&cfg);
    let script: HashMap<usize, Vec<Command>> = HashMap::from([
        (0, vec![Command::SetLabel("PUSTO".into()), Command::StartCalibration]),
        (300, vec![Command::SetLabel("OBECNOSC_RUCH".into())]),
        (420, vec![Command::SetLabel("OBECNOSC_BEZ_RUCHU".into())]),
        (540, vec![Command::StartCalibration]),
        (600, vec![
            Command::LoadCalibration { data: reference_calibration(31), path: Some("x.json".into()) },
            Command::SetLabel("OBECNOSC_RUCH".into()),
        ]),
        (650, vec![Command::SetLabel("PUSTO".into())]),
    ]);
    let mut source = ScriptedSource::new(entries, p.handle(), script);
    let path = dir.path().join("live.tsv");
    let recorder = Arc::new(RecordingWriter::create(&path, &recording_metadata(&cfg, &source, Some("test")), None).unwrap());
    p.recorder = Some(recorder.clone());
    p.bus.subscribe(Box::new(RecordingMarkSink::new(Arc::new(Mutex::new(Some(recorder.clone()))))));
    let live = Trace::new("presence").attach(&mut p);
    p.run(&mut source);
    recorder.close();
    let live = live.lock().unwrap().clone();

    let replayed = replay_recording(&path, None).unwrap().trace;
    assert_eq!(replayed.samples, live.samples);
    assert_eq!(replayed.transitions, live.transitions);
    assert_eq!(replayed.label_changes, live.label_changes);
    assert_eq!(replayed.calibration_intervals, live.calibration_intervals);
    assert_eq!(replayed.calibrations, live.calibrations);
    assert_eq!(replayed.live_transitions(), live.transitions_text());
    assert!(live.transitions.len() >= 3, "{:?}", live.transitions);
    assert_eq!(live.label_changes.len(), 5);
}

#[test]
fn commands_before_run_are_fifo_and_stamped_with_clock() {
    let dir = tempfile::tempdir().unwrap();
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 3.0, 1, false, &[]);
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let h = p.handle();
    h.set_label("PUSTO");
    h.request_calibration();
    h.set_label("OBECNOSC_RUCH");
    let path = dir.path().join("r.tsv");
    let rec = Arc::new(RecordingWriter::create(&path, &json!({}), None).unwrap());
    p.recorder = Some(rec.clone());
    let first = entries[0].time;
    let n = entries.len();
    p.run(&mut ScriptedSource::new(entries, p.handle(), HashMap::new()));
    rec.close();
    let (_, written) = formats::read_recording(&path).unwrap();
    let t = round6(first + 0.0004);
    let head: Vec<(f64, EntryKind, String)> = written[..3].iter().map(|e| (e.time, e.kind.clone(), e.payload.clone())).collect();
    assert_eq!(head, vec![
        (t, EntryKind::Label, "PUSTO".into()),
        (t, EntryKind::Mark, "KALIBRACJA_START".into()),
        (t, EntryKind::Label, "OBECNOSC_RUCH".into()),
    ]);
    assert!(written[3..].iter().all(|e| e.kind == EntryKind::Raw));
    assert_eq!(written.len() - 3, n);
}

#[test]
fn commands_are_applied_between_entries() {
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 2.0, 1, false, &[]);
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    p.bus.subscribe(Box::new(move |e: &mut Event| {
        if let EventData::Label { label, .. } = &e.data {
            s.lock().unwrap().push((e.time, label.clone()));
        }
    }));
    let observed = Arc::new(Mutex::new(Vec::new()));
    let o = observed.clone();
    p.add_observer(Box::new(move |obs: &Observation| o.lock().unwrap().push((obs.time(), obs.label.clone()))));
    let script = HashMap::from([(4, vec![Command::SetLabel("A".into()), Command::SetLabel("B".into())])]);
    let e5 = entries[5].time;
    let e6 = entries[6].time;
    p.run(&mut ScriptedSource::new(entries, p.handle(), script));
    let t = round6(e5 + 0.0004);
    assert_eq!(*seen.lock().unwrap(), vec![(t, "A".to_string()), (t, "B".to_string())]);
    let observed = observed.lock().unwrap();
    assert_eq!(observed[5], (e5, None));
    assert_eq!(observed[6], (e6, Some("B".to_string())));
}

#[test]
fn commands_from_other_thread_keep_order() {
    struct SlowSource {
        n: u64,
        closer: Closer,
    }
    impl Source for SlowSource {
        fn poll(&mut self) -> Poll {
            if self.closer.is_closed() {
                return Poll::End;
            }
            std::thread::sleep(Duration::from_millis(2));
            self.n += 1;
            if self.n % 2 == 1 {
                Poll::Entry(Entry::new(T0 + self.n as f64, EntryKind::Raw, "RSSI,1,-40"))
            } else {
                Poll::Idle
            }
        }
        fn source_id(&self) -> String {
            "slow".into()
        }
        fn clock(&self) -> Clock {
            Clock::new(formats::now)
        }
        fn closer(&self) -> Closer {
            self.closer.clone()
        }
    }
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let labels = Arc::new(Mutex::new(Vec::new()));
    let l = labels.clone();
    p.bus.subscribe(Box::new(move |e: &mut Event| {
        if let EventData::Label { label, .. } = &e.data {
            l.lock().unwrap().push(label.clone());
        }
    }));
    let h = p.handle();
    let mut source = SlowSource { n: 0, closer: Closer::default() };
    let closer = source.closer();
    let worker = std::thread::spawn(move || p.run(&mut source));
    for i in 0..50 {
        h.set_label(&format!("L{i}"));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while labels.lock().unwrap().len() < 50 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.running());
    h.stop();
    closer.close();
    worker.join().unwrap();
    assert!(!h.running());
    let expected: Vec<String> = (0..50).map(|i| format!("L{i}")).collect();
    assert_eq!(*labels.lock().unwrap(), expected);
}

fn frame_entry(t: f64, value: i64) -> Entry {
    let mut vals = vec![0i64; 12];
    for _ in 0..52 {
        vals.push(value);
        vals.push(0);
    }
    vals.extend([0; 12]);
    let line = format!("CSI,0,{}", vals.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(","));
    Entry::new(t, EntryKind::Raw, line)
}

#[test]
fn calibration_window_timing() {
    use rand::{Rng, SeedableRng};
    let mut p = pipeline(&make_cfg(1.0, 4.0));
    let events = events_of(&mut p);
    let t = 100.0;
    p.process_entry(formats::entry_for_command(&Command::StartCalibration, t));
    let mut rng = rand_pcg::Pcg64::seed_from_u64(0);
    let times: Vec<f64> = (0..80).map(|i| round6(t + 0.1 * i as f64)).collect();
    let finished = |ev: &Arc<Mutex<Vec<Event>>>| {
        ev.lock().unwrap().iter().find(|e| e.kind() == "calibration_finished").cloned()
    };
    for &ti in &times {
        p.process_entry(frame_entry(ti, rng.gen_range(15..25)));
        if finished(&events).is_some() {
            break;
        }
    }
    let fin = finished(&events).expect("kalibracja zakonczona");
    let EventData::CalibrationFinished { calibration, .. } = &fin.data else { unreachable!() };
    let collected: Vec<f64> = times.iter().copied().filter(|ti| *ti >= t + 1.0).collect();
    let end = collected.iter().copied().find(|ti| ti - (t + 1.0) >= 4.0).unwrap();
    let n = collected.iter().filter(|ti| **ti <= end).count();
    assert_eq!(calibration.context["end"], json!(end));
    assert_eq!(calibration.context["n_frames"], json!(n));
    assert_eq!(calibration.context["rate"].as_f64().unwrap(), n as f64 / (end - (t + 1.0)));
    assert_eq!(fin.time, end);
}

#[test]
fn observation_for_every_parsed_frame() {
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 30.0, 2, true, &[(5.0, Cmd::Calibrate)]);
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let obs = Arc::new(Mutex::new(Vec::new()));
    let o = obs.clone();
    p.add_observer(Box::new(move |x: &Observation| o.lock().unwrap().push(x.clone())));
    let n_parsed = entries
        .iter()
        .filter(|e| e.kind == EntryKind::Raw && e.payload.starts_with("CSI,") && formats::parse_csi_line(&e.payload).is_ok())
        .count();
    p.run(&mut VecSource::new(entries));
    let obs = obs.lock().unwrap();
    assert_eq!(obs.len(), n_parsed);
    assert!(obs.iter().any(|o| o.calibrating));
    assert_eq!(obs[0].detectors["presence"].state, State::NoCalibration);
    let other: Vec<_> = obs.iter().filter(|o| o.frame.amplitudes.len() != 64 && !o.calibrating).collect();
    assert!(!other.is_empty() && !other.iter().any(|o| o.accepted));
    assert!(obs.iter().any(|o| o.accepted));
}

#[test]
fn recalibration_resets_detector() {
    let entries = build_entries(&default_segments(), 35.0, 8, true, &[(0.0, Cmd::Calibrate)]);
    let last = entries.last().unwrap().time;
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    p.run(&mut VecSource::new(entries));
    assert!(p.calibrated);
    p.process_entry(formats::entry_for_command(&Command::StartCalibration, last));
    assert!(!p.calibrated && p.calibration.is_none());
    let presence = p.detector("presence").unwrap();
    assert_eq!(presence.snapshot().state, State::Calibrating);
    assert!(!presence.calibrated());
    assert!(!p.filters[0].calibrated());
}

#[test]
fn calibration_events_and_failure() {
    let mut p = pipeline(&make_cfg(0.0, 1.0));
    let events = events_of(&mut p);
    p.run(&mut VecSource::new(build_entries(&segments(&[(0.0, EMPTY)]), 5.0, 1, false, &[(0.0, Cmd::Calibrate)])));
    let events = events.lock().unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.kind()).collect();
    assert_eq!(kinds[0], "calibration_started");
    assert!(kinds.contains(&"calibration_failed") && !kinds.contains(&"calibration_finished"));
    let failed = events.iter().find(|e| e.kind() == "calibration_failed").unwrap();
    let EventData::CalibrationFailed { reason, load } = &failed.data else { unreachable!() };
    assert!(reason.starts_with("Za malo pakietow"), "{reason}");
    assert!(!load);
    assert_eq!(p.detector("presence").unwrap().snapshot().state, State::NoCalibration);
}

#[test]
fn load_calibration_command_enables_detection() {
    let cal = reference_calibration(31);
    let entries = build_entries(&default_segments(), 70.0, 14, true, &[(0.5, Cmd::Load(cal))]);
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let trace = Trace::new("presence").attach(&mut p);
    p.run(&mut VecSource::new(entries));
    let trace = trace.lock().unwrap();
    assert!(p.calibrated && trace.calibration_errors.is_empty());
    assert!(trace.transitions.len() >= 2, "{:?}", trace.transitions);
}

#[test]
fn broken_or_old_loaded_calibration_reports_error() {
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let events = events_of(&mut p);
    let bad = formats::normalize_calibration(&json!({
        "format": formats::CALIBRATION_FORMAT, "version": formats::CALIBRATION_VERSION,
        "filters": {}, "detectors": {}})).unwrap();
    p.process_entry(formats::entry_for_command(&Command::LoadCalibration { data: bad, path: None }, 1.0));
    {
        let ev = events.lock().unwrap();
        let EventData::CalibrationFailed { reason, load } = &ev.last().unwrap().data else { panic!() };
        assert!(*load && (reason.contains("brakuje") || reason.contains("nie ma sekcji")), "{reason}");
    }
    assert!(!p.calibrated);
    let mut old = reference_calibration(31);
    old.version = 2;
    p.process_entry(formats::entry_for_command(&Command::LoadCalibration { data: old, path: None }, 2.0));
    let ev = events.lock().unwrap();
    let EventData::CalibrationFailed { reason, .. } = &ev.last().unwrap().data else { panic!() };
    assert!(reason.contains("skalibruj od nowa"), "{reason}");
    assert!(!p.calibrated);
}

#[test]
fn ignore_calibration_entries_for_external_calibration() {
    let dir = tempfile::tempdir().unwrap();
    let entries = build_entries(&default_segments(), 70.0, 15, true, &[(0.0, Cmd::Calibrate)]);
    let first = entries[0].time;
    let path = write_recording(&dir.path().join("r.tsv"), &entries, json!({}));
    let mut p = build_pipeline(&make_cfg(2.0, 20.0), EventBus::strict(), false, false).unwrap();
    p.apply_calibration(reference_calibration(31)).unwrap();
    let trace = Trace::new("presence").attach(&mut p);
    p.run(&mut RecordingSource::open(&path).unwrap());
    let trace = trace.lock().unwrap();
    assert!(trace.calibrations.is_empty());
    assert_eq!(trace.calibration_intervals, vec![(first, first + 2.0 + 20.0)]);
    assert_eq!(trace.samples[0].state, Some(State::Empty));
}

#[test]
fn calibrate_on_other_frames() {
    let mut p1 = pipeline(&make_cfg(2.0, 20.0));
    let frames = Arc::new(Mutex::new(Vec::new()));
    let f = frames.clone();
    p1.add_observer(Box::new(move |o: &Observation| f.lock().unwrap().push(o.frame.clone())));
    p1.run(&mut VecSource::new(build_entries(&segments(&[(0.0, EMPTY)]), 30.0, 16, true, &[])));
    let frames = frames.lock().unwrap().clone();
    let mut p2 = pipeline(&make_cfg(2.0, 20.0));
    let cal = p2.calibrate_on(&frames, frames[0].time, frames.last().unwrap().time).unwrap();
    assert!(p2.calibrated);
    assert_eq!(cal.context["n_frames"], json!(frames.len()));
}

#[test]
fn snapshot_only_when_enabled() {
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 3.0, 1, true, &[(0.0, Cmd::Calibrate)]);
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    p.run(&mut VecSource::new(entries.clone()));
    assert!(p.handle().snapshot().is_none());
    let mut p = build_pipeline(&make_cfg(2.0, 20.0), EventBus::strict(), true, true).unwrap();
    p.run(&mut VecSource::new(entries));
    let snap = p.handle().snapshot().unwrap();
    assert!(snap.calibration_run.is_some() && snap.n_frames > 0);
    assert_eq!(snap.detectors["presence"].snapshot.state, State::Calibrating);
    assert!(!snap.calibrated);
}

#[test]
fn receive_lag_quiet_while_program_keeps_up() {
    let mut lag = ReceiveLag::default();
    for i in 0..1000 {
        let t = T0 + i as f64 * 0.1 + 0.003 * (i % 3) as f64;
        assert!(lag.update(t, 5000 + i * 100).is_none());
    }
    assert!(lag.max_lag_s < 0.01);
}

#[test]
fn receive_lag_warns_repeats_and_recovers() {
    let mut lag = ReceiveLag::new(1.0, 10.0);
    let mut warnings = Vec::new();
    let mut t = T0;
    for i in 0..400 {
        t = T0 + i as f64 * 0.15;
        if let Some(w) = lag.update(t, i * 100) {
            warnings.push((t, w));
        }
    }
    assert!(warnings.iter().all(|(_, w)| w.1));
    assert!(warnings[0].1 .0 > 1.0);
    let gaps: Vec<f64> = warnings.windows(2).map(|w| w[1].0 - w[0].0).collect();
    assert!(!gaps.is_empty() && gaps.iter().cloned().fold(f64::INFINITY, f64::min) >= 10.0 - 1e-6);
    assert!((lag.max_lag_s - 399.0 * 0.05).abs() < 1e-6);
    assert_eq!(lag.update(t + 0.1, 50), Some((0.0, false)));
    assert_eq!(lag.update(t + 0.2, 150), None);
}

#[test]
fn pipeline_publishes_serial_lag() {
    let entries = build_entries(&segments(&[(0.0, EMPTY)]), 20.0, 5, true, &[]);
    let stretched: Vec<Entry> =
        entries.iter().map(|e| Entry::new(round6(T0 + (e.time - T0) * 1.5), e.kind.clone(), e.payload.clone())).collect();
    let mut p = pipeline(&make_cfg(2.0, 20.0));
    let events = events_of(&mut p);
    p.run(&mut VecSource::new(stretched));
    let lag: Vec<Event> = events.lock().unwrap().iter().filter(|e| e.kind() == "serial_lag").cloned().collect();
    assert!(!lag.is_empty() && lag[0].sender == "pipeline");
    assert!(matches!(lag[0].data, EventData::SerialLag { active: true, .. }));
    assert!(p.lag.max_lag_s > 5.0);
    let mut normal = pipeline(&make_cfg(2.0, 20.0));
    let ev = events_of(&mut normal);
    normal.run(&mut VecSource::new(entries));
    assert!(!ev.lock().unwrap().iter().any(|e| e.kind() == "serial_lag"));
}

// ----------------------------------------------------------- na zywo (Monitor)

fn simulator(segments: Vec<(f64, String)>, seed: u64, duration: f64, speed: f64) -> SimulatorSource {
    SimulatorSource::new(SimulatorParams {
        scenario: segments,
        seed,
        packets_per_s: 10.0,
        extras: true,
        labels: true,
        speed,
        duration_s: Some(duration),
        start_time: Some(T0),
    })
    .unwrap()
}

fn live_cfg(dir: &std::path::Path) -> wifi_sensing::config::Config {
    let mut cfg = make_cfg(1.0, 8.0);
    cfg.output.events_dir = dir.join("events").display().to_string();
    cfg.output.calibration_dir = dir.join("calibrations").display().to_string();
    cfg.output.recordings_dir = dir.join("recordings").display().to_string();
    cfg
}

#[test]
fn live_monitor_run_then_replay_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = live_cfg(dir.path());
    let source = simulator(segments(&[(0.0, EMPTY), (12.0, MOTION), (17.0, STATIC), (23.0, EMPTY)]), 5, 30.0, 0.0);
    let mut monitor = Monitor::new(cfg, Box::new(source), wifi_sensing::null_log(), true).unwrap();
    let path = dir.path().join("live.tsv");
    monitor.start_recording(&path, Some("test"), "PUSTO").unwrap();
    monitor.start_calibration();
    monitor.start();
    monitor.wait(Some(Duration::from_secs(60)), &|| false);
    assert!(!monitor.running());
    monitor.stop();
    assert!(!monitor.failed());
    assert_eq!(monitor.state(), Some(State::Empty));
    assert_eq!(monitor.pipeline().unwrap().calibration.as_ref().map(|c| c.version), Some(3));
    // kalibracja zapisana w pliku
    let cal_files = std::fs::read_dir(dir.path().join("calibrations")).unwrap().count();
    assert_eq!(cal_files, 1);

    let result = replay_recording(&path, None).unwrap();
    let trace = &result.trace;
    assert!(trace.calibration_errors.is_empty());
    assert_eq!(trace.calibrations.len(), 1);
    let live = trace.live_transitions();
    assert_eq!(live, trace.transitions_text());
    let states: Vec<&str> = live.iter().map(|(_, _, s)| s.as_str()).collect();
    assert!(states.contains(&MOTION) && states.contains(&STATIC), "{states:?}");
    assert_eq!(*states.last().unwrap(), EMPTY);
    assert_eq!((live[0].1.as_str(), live[0].2.as_str()), (EMPTY, MOTION));
    // progi na zywo == progi z odtworzenia
    let mark = trace.recorded_marks.iter().find(|(_, n, _)| n == formats::MARK_CALIBRATION_END).unwrap();
    assert_eq!(mark.2.as_ref().unwrap()["prog_ruchu"], trace.calibrations[0].detectors["presence"]["motion_threshold"]);
    assert!(trace.samples.len() > 250);
    // pliki zdarzen dla zmian stanu
    assert!(std::fs::read_dir(dir.path().join("events")).unwrap().count() >= 3);
}

#[test]
fn headless_run_monitor_returns_zero_and_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = live_cfg(dir.path());
    cfg.recording.enabled = true;
    cfg.recording.name = "demo test!".into();
    let source = simulator(segments(&[(0.0, EMPTY)]), 2, 12.0, 0.0);
    let code = run_monitor(cfg, Box::new(source), None, wifi_sensing::null_log(), &|| false);
    assert_eq!(code, 0);
    let recs: Vec<_> = std::fs::read_dir(dir.path().join("recordings")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(recs.len(), 1);
    let name = recs[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("demo_test_") && name.ends_with(".tsv"), "{name}");
    let (meta, entries) = formats::read_recording(&recs[0]).unwrap();
    assert_eq!(meta["zrodlo"], "simulator");
    assert!(meta["config"]["calibration"]["duration_s"] == json!(8.0));
    assert!(entries.iter().any(|e| e.payload.starts_with("KALIBRACJA_KONIEC")));
}

#[test]
fn monitor_paced_simulator_stops_quickly() {
    let dir = tempfile::tempdir().unwrap();
    let source = simulator(segments(&[(0.0, EMPTY)]), 2, 1000.0, 1.0);
    let mut monitor = Monitor::new(live_cfg(dir.path()), Box::new(source), wifi_sensing::null_log(), true).unwrap();
    monitor.start_calibration();
    monitor.start();
    std::thread::sleep(Duration::from_millis(400));
    assert!(monitor.running());
    let handle = monitor.handle();
    assert!(handle.running());
    let snap = handle.snapshot().unwrap();
    assert!(snap.calibration_run.is_some());
    let started = std::time::Instant::now();
    monitor.stop();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!monitor.running() && !handle.running());
}
