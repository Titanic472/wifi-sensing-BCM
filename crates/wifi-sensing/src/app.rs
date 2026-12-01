//! Skladanie aplikacji z elementow: potok z konfiguracji, odbiorcy zdarzen,
//! nagrywanie, watek przetwarzania. Tu (a nie w potoku) sa decyzje "co podlaczyc".

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::config::{build_detectors, build_filters, config_from_metadata, Config, ConfigError};
use crate::events::{
    AlarmSink, CalibrationFileSink, ConsoleSink, ConsoleStats, EventBus, JsonEventSink, RecorderSlot,
    RecordingMarkSink, Trace,
};
use crate::formats::{self, read_calibration, RecordingWriter};
use crate::model::{label_keys_json, Entry, Observation, State, LABEL_KEYS, PRESENCE};
use crate::pipeline::{Pipeline, PipelineHandle, PipelineOptions};
use crate::sources::{Closer, RecordingSource, Source};
use crate::{Log, VERSION};

/// Potok z filtrami i detektorami z konfiguracji (bez odbiorcow I/O).
pub fn build_pipeline(
    cfg: &Config,
    bus: EventBus,
    keep_snapshots: bool,
    follow_calibration_entries: bool,
) -> Result<Pipeline, ConfigError> {
    let options = PipelineOptions {
        calibration_delay_s: cfg.calibration.delay_s,
        calibration_s: cfg.calibration.duration_s,
        keep_snapshots,
        follow_calibration_entries,
        ..PipelineOptions::default()
    };
    Ok(Pipeline::new(build_filters(cfg)?, build_detectors(cfg)?, bus, options))
}

/// <dir>/<nazwa>_<data_czas>.tsv (nazwa oczyszczona ze znakow specjalnych).
pub fn recording_path(directory: &Path, name: &str) -> PathBuf {
    let mut safe = String::new();
    let mut in_bad = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            safe.push(c);
            in_bad = false;
        } else if !in_bad {
            safe.push('_');
            in_bad = true;
        }
    }
    let safe = safe.trim_matches('_');
    let safe = if safe.is_empty() { "nagranie" } else { safe };
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
    directory.join(format!("{safe}_{stamp}.tsv"))
}

/// Metadane nagrania; "config" to pelna konfiguracja, z ktorej korzysta odtworzenie.
pub fn recording_metadata(cfg: &Config, source: &dyn Source, note: Option<&str>) -> Value {
    let mut m = Map::new();
    m.insert("start".into(), json!(formats::iso_now()));
    m.insert("port".into(), json!(source.port()));
    m.insert("baudrate".into(), json!(source.baudrate()));
    m.insert("opis".into(), json!(note));
    m.insert("klawisze_etykiet".into(), label_keys_json());
    m.insert("zrodlo".into(), json!(source.source_id()));
    m.insert("program".into(), json!(format!("wifi_sensing {VERSION}")));
    m.insert("config".into(), cfg.to_value());
    Value::Object(m)
}

/// Aplikacja na zywo: zrodlo + potok + odbiorcy (konsola, alarm, pliki JSON,
/// kalibracje, znaczniki w nagraniu) i watek przetwarzania.
pub struct Monitor {
    cfg: Config,
    log: Log,
    pipeline: Option<Pipeline>,
    source: Option<Box<dyn Source>>,
    handle: PipelineHandle,
    closer: Closer,
    source_id: String,
    recorder: Option<Arc<RecordingWriter>>,
    recorder_slot: RecorderSlot,
    thread: Option<JoinHandle<Option<Pipeline>>>,
    finished: Option<Pipeline>,
    failed: Arc<AtomicBool>,
    stopped: bool,
}

impl Monitor {
    pub fn new(cfg: Config, source: Box<dyn Source>, log: Log, keep_snapshots: bool) -> Result<Monitor, ConfigError> {
        let mut pipeline = build_pipeline(&cfg, EventBus::new(false, log.clone()), keep_snapshots, true)?;
        let recorder_slot: RecorderSlot = Arc::new(Mutex::new(None));
        pipeline.bus.subscribe(Box::new(CalibrationFileSink::new(&cfg.output.calibration_dir)));
        // po zapisie kalibracji (potrzebuje sciezki pliku)
        pipeline.bus.subscribe(Box::new(RecordingMarkSink::new(recorder_slot.clone())));
        pipeline.bus.subscribe(Box::new(AlarmSink::new(log.clone())));
        pipeline.bus.subscribe(Box::new(ConsoleSink::new(log.clone())));
        let mut stats = ConsoleStats::new(log.clone(), 100);
        pipeline.add_observer(Box::new(move |obs: &Observation| stats.observe(obs)));
        pipeline.bus.subscribe(Box::new(JsonEventSink::new(&cfg.output.events_dir, log.clone())));
        Ok(Monitor {
            handle: pipeline.handle(),
            closer: source.closer(),
            source_id: source.source_id(),
            cfg,
            log,
            pipeline: Some(pipeline),
            source: Some(source),
            recorder: None,
            recorder_slot,
            thread: None,
            finished: None,
            failed: Arc::new(AtomicBool::new(false)),
            stopped: false,
        })
    }

    /// Potok przed start() (dopiecie obserwatorow i odbiorcow, np. panelu).
    /// Po zakonczeniu (stop()) zwraca potok z watku. Panic, gdy watek trwa.
    pub fn pipeline_mut(&mut self) -> &mut Pipeline {
        if let Some(p) = self.pipeline.as_mut() {
            return p;
        }
        self.finished.as_mut().expect("potok dziala w watku przetwarzania (wolac przed start() albo po stop())")
    }

    /// Potok przed start() albo po stop() (None, gdy watek trwa albo zakonczyl sie bledem).
    pub fn pipeline(&self) -> Option<&Pipeline> {
        self.pipeline.as_ref().or(self.finished.as_ref())
    }

    pub fn handle(&self) -> PipelineHandle {
        self.handle.clone()
    }

    pub fn source_id(&self) -> String {
        self.source_id.clone()
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Wolac przed start(): nagranie obejmuje wszystko od poczatku.
    pub fn start_recording(&mut self, path: &Path, note: Option<&str>, label: &str) -> Result<(), String> {
        let (Some(pipeline), Some(source)) = (self.pipeline.as_mut(), self.source.as_ref()) else {
            return Err("nagrywanie trzeba wlaczyc przed start()".into());
        };
        let metadata = recording_metadata(&self.cfg, source.as_ref(), note);
        let writer = RecordingWriter::create(path, &metadata, None)
            .map_err(|e| format!("nie mozna utworzyc nagrania {}: {e}", path.display()))?;
        let writer = Arc::new(writer);
        pipeline.recorder = Some(writer.clone());
        *self.recorder_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(writer.clone());
        self.recorder = Some(writer);
        self.handle.set_label(label);
        (self.log)(&format!("[NAGRANIE] Zapis do {} (etykieta poczatkowa: {label})", path.display()));
        let keys: Vec<String> = LABEL_KEYS.iter().map(|(k, v)| format!("{k} = {v}")).collect();
        (self.log)(&format!("[NAGRANIE] Etykiety w panelu: {}", keys.join(", ")));
        Ok(())
    }

    /// Plik biezacego nagrania.
    pub fn recording_path(&self) -> Option<PathBuf> {
        self.recorder.as_ref().map(|r| r.path())
    }

    pub fn set_label(&self, label: &str) {
        self.handle.set_label(label);
    }

    pub fn start_calibration(&self) {
        self.handle.request_calibration();
    }

    /// Err od razu, gdy pliku nie da sie wczytac.
    pub fn load_calibration(&self, path: &Path) -> Result<(), String> {
        let calibration = read_calibration(path)?;
        self.handle.load_calibration(calibration, Some(path.display().to_string()));
        Ok(())
    }

    /// Uruchamia watek przetwarzania.
    pub fn start(&mut self) {
        let (Some(mut pipeline), Some(mut source)) = (self.pipeline.take(), self.source.take()) else {
            return;
        };
        let log = self.log.clone();
        let failed = self.failed.clone();
        let thread = std::thread::Builder::new()
            .name("wifi-sensing".into())
            .spawn(move || {
                log("Rozpoczynam zbieranie danych CSI...");
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pipeline.run(source.as_mut());
                }));
                let out = match result {
                    Ok(()) => Some(pipeline),
                    Err(e) => {
                        failed.store(true, Ordering::SeqCst);
                        let msg = e
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| "nieznany blad".into());
                        log(&format!("[BLAD] Blad przetwarzania danych: {msg}"));
                        None
                    }
                };
                log("Zbieranie danych zatrzymane");
                out
            })
            .expect("nie mozna uruchomic watku przetwarzania");
        self.thread = Some(thread);
    }

    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Czeka na koniec zrodla, uplyw `duration` (czas rzeczywisty) albo interrupted()==true.
    pub fn wait(&self, duration: Option<Duration>, interrupted: &dyn Fn() -> bool) {
        let deadline = duration.map(|d| Instant::now() + d);
        while self.running() {
            if interrupted() {
                return;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Zatrzymuje potok i zrodlo, czeka na watek, zamyka nagranie.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        (self.log)("Zatrzymuje monitoring...");
        self.shutdown();
        if let Some(rec) = &self.recorder {
            rec.close();
            (self.log)(&format!("[NAGRANIE] Zapisano {} wpisow w {}", rec.lines_written(), rec.path().display()));
        }
    }

    fn shutdown(&mut self) {
        self.handle.stop();
        self.closer.close();
        if let Some(thread) = self.thread.take() {
            if let Ok(Some(pipeline)) = thread.join() {
                self.finished = Some(pipeline);
            }
        }
    }

    /// Czy watek przetwarzania zakonczyl sie bledem (panic).
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }

    /// Stan detektora obecnosci z migawki (None bez migawek albo przed pierwszym wpisem).
    pub fn state(&self) -> Option<State> {
        if let Some(p) = self.pipeline() {
            return p.detector(PRESENCE).map(|d| d.snapshot().state);
        }
        self.handle.snapshot()?.detectors.get(PRESENCE).map(|d| d.snapshot.state)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if !self.stopped {
            self.shutdown();
            if let Some(rec) = &self.recorder {
                rec.close();
            }
        }
    }
}

/// Pelny przebieg na zywo bez panelu (konsola). Zwraca kod wyjscia.
pub fn run_monitor(
    cfg: Config,
    source: Box<dyn Source>,
    duration: Option<Duration>,
    log: Log,
    interrupted: &dyn Fn() -> bool,
) -> i32 {
    let mut monitor = match Monitor::new(cfg.clone(), source, log.clone(), false) {
        Ok(m) => m,
        Err(e) => {
            log(&format!("[BLAD] Konfiguracja: {e}"));
            return 2;
        }
    };
    // Nagrywanie startuje przed kalibracja, zeby kalibracja tez byla w pliku
    if cfg.recording.enabled {
        let path = recording_path(Path::new(&cfg.output.recordings_dir), &cfg.recording.name);
        if let Err(e) = monitor.start_recording(&path, cfg.recording.note.as_deref(), &cfg.recording.label) {
            log(&format!("[BLAD] {e}"));
            monitor.stop();
            return 1;
        }
    }
    if let Some(load) = &cfg.calibration.load {
        if let Err(e) = monitor.load_calibration(Path::new(load)) {
            log(&format!("[BLAD] Nie udalo sie wczytac kalibracji {load}: {e}"));
            monitor.stop();
            log("Laboratorium zatrzymane. Do widzenia!");
            return 1;
        }
    } else {
        monitor.start_calibration();
    }
    log("Laboratorium uruchomione");
    log("Tryb bez okna (Ctrl+C konczy)");
    log("");
    monitor.start();
    monitor.wait(duration, interrupted);
    monitor.stop();
    log("Laboratorium zatrzymane. Do widzenia!");
    if monitor.failed() {
        1
    } else {
        0
    }
}

/// Wynik odtworzenia nagrania.
pub struct ReplayResult {
    pub trace: Trace,
    pub config: Config,
    pub metadata: Map<String, Value>,
    pub entries: Vec<Entry>,
    pub pipeline: Pipeline,
}

/// Przepuszcza nagranie przez potok (ta sama sciezka co na zywo). Bez `cfg`
/// uzywa konfiguracji zapisanej w nagraniu.
pub fn replay_recording(path: &Path, cfg: Option<Config>) -> Result<ReplayResult, String> {
    let mut source = RecordingSource::open(path)?;
    let cfg = cfg.unwrap_or_else(|| config_from_metadata(&source.metadata));
    let mut pipeline = build_pipeline(&cfg, EventBus::strict(), false, true).map_err(|e| e.to_string())?;
    let trace = Trace::new(PRESENCE).attach(&mut pipeline);
    pipeline.run(&mut source);
    let trace = trace.lock().unwrap_or_else(|p| p.into_inner()).clone();
    Ok(ReplayResult {
        trace,
        config: cfg,
        metadata: std::mem::take(&mut source.metadata),
        entries: std::mem::take(&mut source.entries),
        pipeline,
    })
}
