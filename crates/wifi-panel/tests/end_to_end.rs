//! Symulator -> Monitor (backend) -> most panelu, latarka i caly run_panel.
//! Port frontend/tests/test_end_to_end.py i testu symulatora z test_torch_sync.py.

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use wifi_panel::bridge::{Bridge, PipelineView};
use wifi_panel::torch_sync::{TorchControl, TorchSync, OFF_DELAY_S};
use wifi_panel::{run_panel, PanelOptions};
use wifi_sensing::app::Monitor;
use wifi_sensing::config::Config;
use wifi_sensing::model::{Event, Observation, State};
use wifi_sensing::sources::{SimulatorParams, SimulatorSource, Source};
use wifi_sensing::{null_log, Log};

use common::{next_data, open_stream, request};

fn work_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wifi-panel-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn config(name: &str) -> Config {
    let dir = work_dir(name);
    let mut cfg = Config::default();
    cfg.output.events_dir = dir.join("zdarzenia").display().to_string();
    cfg.output.calibration_dir = dir.join("kalibracje").display().to_string();
    cfg.output.recordings_dir = dir.join("nagrania").display().to_string();
    cfg.calibration.delay_s = 1.0;
    cfg.calibration.duration_s = 10.0;
    cfg
}

fn simulator(scenario: &[(f64, &str)], duration_s: f64) -> Box<dyn Source> {
    Box::new(
        SimulatorSource::new(SimulatorParams {
            scenario: scenario.iter().map(|(t, s)| (*t, s.to_string())).collect(),
            seed: 1,
            packets_per_s: 10.0,
            extras: false,
            labels: true,
            speed: 0.0,
            duration_s: Some(duration_s),
            start_time: None,
        })
        .unwrap(),
    )
}

#[test]
fn simulator_through_monitor_reaches_bridge() {
    let source = simulator(&[(0.0, "PUSTO"), (25.0, "OBECNOSC_RUCH"), (40.0, "PUSTO")], 60.0);
    let mut monitor = Monitor::new(config("bridge"), source, null_log(), true).unwrap();
    let bridge = Arc::new(Bridge::new(Arc::new(monitor.handle()) as Arc<dyn PipelineView>, monitor.source_id()));
    {
        let pipeline = monitor.pipeline_mut();
        let b = bridge.clone();
        pipeline.add_observer(Box::new(move |obs: &Observation| b.observe(obs)));
        let b = bridge.clone();
        pipeline.bus.subscribe(Box::new(move |event: &mut Event| b.on_event(event)));
    }
    monitor.start_calibration();
    monitor.start();
    monitor.wait(Some(Duration::from_secs(30)), &|| false);
    monitor.stop();

    let update = bridge.next_update().unwrap();
    let frames = update["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 600);
    let seqs: Vec<u64> = frames.iter().map(|f| f[0].as_u64().unwrap()).collect();
    assert_eq!(seqs, (1..=600).collect::<Vec<_>>());

    let texts: Vec<(String, String)> = update["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["level"].as_str().unwrap().to_string(), e["text"].as_str().unwrap().to_string()))
        .collect();
    assert!(texts.iter().any(|(l, t)| l == "ok" && t.starts_with("Kalibracja zakończona")), "{texts:?}");
    assert!(texts.iter().any(|(l, _)| l == "alarm"), "{texts:?}"); // PUSTO -> RUCH
    assert!(texts.iter().any(|(l, t)| l == "state" && t.starts_with("Ruch → Pusto")), "{texts:?}");

    let status = &update["status"];
    assert_eq!(status["calibrated"], json!(true));
    assert_eq!(status["state"], "PUSTO");
    assert_eq!(status["running"], json!(false));
    assert_eq!(status["source"], "simulator");
    assert_eq!(status["pps"], json!(10.0));
}

#[derive(Default)]
struct FakeTorch {
    value: Mutex<bool>,
    changes: Mutex<Vec<bool>>,
}

impl TorchControl for FakeTorch {
    fn anybody_here(&self) -> bool {
        *self.value.lock().unwrap()
    }
    fn set_anybody_here(&self, value: bool) {
        *self.value.lock().unwrap() = value;
        self.changes.lock().unwrap().push(value);
    }
}

/// (czas, stan detektora, latarka) po kazdej ramce
type Timeline = Vec<(f64, Option<State>, bool)>;

#[test]
fn simulator_through_monitor_drives_torch() {
    let source = simulator(&[(0.0, "PUSTO"), (25.0, "OBECNOSC_RUCH"), (40.0, "PUSTO")], 70.0);
    let mut monitor = Monitor::new(config("torch"), source, null_log(), true).unwrap();
    let torch = Arc::new(FakeTorch::default());
    let mut sync = TorchSync::new(torch.clone() as Arc<dyn TorchControl>, OFF_DELAY_S, null_log());
    // (czas, stan detektora, latarka) po kazdej ramce
    let timeline: Arc<Mutex<Timeline>> = Arc::default();
    {
        let timeline = timeline.clone();
        let torch = torch.clone();
        monitor.pipeline_mut().add_observer(Box::new(move |obs: &Observation| {
            sync.observe(obs);
            let state = obs.detectors.get("presence").map(|s| s.state);
            timeline.lock().unwrap().push((obs.time(), state, torch.anybody_here()));
        }));
    }
    monitor.start_calibration();
    monitor.start();
    monitor.wait(Some(Duration::from_secs(30)), &|| false);
    monitor.stop();

    assert_eq!(*torch.changes.lock().unwrap(), vec![true, false]);
    let timeline = timeline.lock().unwrap();
    let presence: Vec<f64> = timeline
        .iter()
        .filter(|(_, s, _)| s.is_some_and(State::is_presence))
        .map(|(t, _, _)| *t)
        .collect();
    assert!(!presence.is_empty(), "detektor nie wykryl obecnosci");
    let first_on = timeline.iter().find(|(_, _, on)| *on).unwrap().0;
    let first_off = timeline.iter().find(|(t, _, on)| *t > first_on && !on).unwrap().0;
    assert_eq!(first_on, presence[0]);
    let delay = first_off - presence.last().unwrap();
    assert!((delay - 10.0).abs() <= 0.15, "latarka zgasla po {delay} s"); // 10 pakietow/s
}

#[test]
fn run_panel_serves_live_data_until_interrupted() {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let log: Log = {
        let lines = lines.clone();
        Arc::new(move |msg: &str| lines.lock().unwrap().push(msg.to_string()))
    };
    let interrupted = Arc::new(AtomicBool::new(false));
    let source = simulator(&[(0.0, "PUSTO"), (20.0, "OBECNOSC_RUCH")], 40.0);
    let opts = PanelOptions {
        host: "127.0.0.1".into(),
        port: 0,
        open_browser: false,
        duration: None,
        torch_port: Some(0),
    };
    let thread = {
        let interrupted = interrupted.clone();
        let log = log.clone();
        let cfg = config("run");
        std::thread::spawn(move || run_panel(cfg, source, opts, log, interrupted))
    };

    // Czekamy, az zrodlo sie skonczy i panel pokazuje ostatni stan
    let deadline = Instant::now() + Duration::from_secs(30);
    let url = loop {
        let snapshot = lines.lock().unwrap().clone();
        let url = snapshot.iter().find_map(|l| {
            l.strip_prefix("[PANEL] Panel dziala pod adresem ").map(|r| r.split_whitespace().next().unwrap().to_string())
        });
        if let Some(url) = url {
            if snapshot.iter().any(|l| l.starts_with("[PANEL] Zrodlo danych zakonczylo sie")) {
                break url;
            }
        }
        assert!(Instant::now() < deadline, "panel nie wystartowal: {snapshot:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    let port: u16 = url.trim_end_matches('/').rsplit(':').next().unwrap().parse().unwrap();
    let addr = format!("127.0.0.1:{port}").parse().unwrap();

    let (_, mut reader) = open_stream(addr, "/stream");
    let init: Value = serde_json::from_str(&next_data(&mut reader)).unwrap();
    assert_eq!(init["type"], "init");
    assert!(!init["frames"].as_array().unwrap().is_empty());
    let status = &init["status"];
    assert_eq!(status["calibrated"], json!(true));
    assert_eq!(status["running"], json!(false));
    assert_eq!(status["source"], "simulator");
    assert_eq!(status["state"], "OBECNOSC_RUCH");

    let res = request(addr, "POST", "/api/key", br#"{"key": "0"}"#, &[("Content-Type", "application/json")]);
    assert_eq!(res.status, 200);

    interrupted.store(true, Ordering::SeqCst);
    assert_eq!(thread.join().unwrap(), 0);
    let lines = lines.lock().unwrap();
    assert!(lines.iter().any(|l| l == "Panel zatrzymany. Do widzenia!"), "{lines:?}");
    assert!(lines.iter().any(|l| l == "[LATARKA] Wlaczona: wykryto obecnosc"), "{lines:?}");
}

#[test]
fn run_panel_reports_busy_port() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = busy.local_addr().unwrap().port();
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let log: Log = {
        let lines = lines.clone();
        Arc::new(move |msg: &str| lines.lock().unwrap().push(msg.to_string()))
    };
    let opts = PanelOptions { host: "127.0.0.1".into(), port, open_browser: false, duration: None, torch_port: None };
    let code = run_panel(config("busy"), simulator(&[(0.0, "PUSTO")], 5.0), opts, log, Arc::new(AtomicBool::new(false)));
    assert_eq!(code, 1);
    let lines = lines.lock().unwrap();
    assert!(lines[0].starts_with(&format!("[BLAD] Nie mozna uruchomic panelu na 127.0.0.1:{port}")), "{lines:?}");
    assert_eq!(lines[1], "Wybierz inny port opcja --http-port");
}
