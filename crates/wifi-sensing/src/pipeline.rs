//! Potok: zrodlo -> parser -> filtry -> detektory -> szyna zdarzen.
//!
//! Jedna sciezka dla trybu na zywo, nagrania i symulatora; wymienne jest tylko
//! zrodlo. Wszystko dzieje sie w jednym watku (tym, ktory wola run()).
//!
//! Komendy (kalibracja, etykieta, wczytanie kalibracji) mozna wysylac z
//! dowolnego watku przez `PipelineHandle`. Trafiaja do kolejki; potok wykonuje
//! je miedzy wpisami: stempluje czasem ze zrodla, zamienia na wpis nagrania
//! (LABEL albo MARK), zapisuje do nagrania i przetwarza dokladnie tak samo jak
//! wpis odczytany z nagrania.
//!
//! Kalibracja (zarzadza nia potok, nie detektor): znacznik KALIBRACJA_START w
//! chwili t; ramki z czasem < t + opoznienie sa pomijane; potem zbierane do
//! pierwszej ramki, dla ktorej czas - (t + opoznienie) >= czas_kalibracji (ta
//! ramka tez wchodzi); filtry kalibruja sie po kolei, potem detektory.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::detectors::Detector;
use crate::events::{BusContext, EventBus};
use crate::filters::Filter;
use crate::formats::{self, RecordingWriter};
use crate::model::{
    CalibrationContext, CalibrationFile, Command, CommandSink, DetectorStatus, Entry, EntryKind, Event, EventData,
    Frame, Observation, Snapshot, PIPELINE, RECORDING,
};
use crate::sources::{Clock, Poll, Source};

/// Od takiego opoznienia odbioru ostrzegamy.
pub const LAG_WARNING_S: f64 = 1.0;
/// Co tyle sekund powtarzamy ostrzezenie, dopoki trwa.
pub const LAG_REPEAT_S: f64 = 10.0;

/// Pilnuje, czy program nadaza za odbiornikiem (patrz pipeline.py ReceiveLag).
#[derive(Clone, Debug)]
pub struct ReceiveLag {
    pub warning_s: f64,
    pub repeat_s: f64,
    /// biezace opoznienie
    pub lag_s: f64,
    /// najwieksze od poczatku przebiegu
    pub max_lag_s: f64,
    base: Option<f64>,
    last_esp_ms: Option<i64>,
    active: bool,
    last_warning: Option<f64>,
}

impl Default for ReceiveLag {
    fn default() -> ReceiveLag {
        ReceiveLag::new(LAG_WARNING_S, LAG_REPEAT_S)
    }
}

impl ReceiveLag {
    pub fn new(warning_s: f64, repeat_s: f64) -> ReceiveLag {
        ReceiveLag {
            warning_s,
            repeat_s,
            lag_s: 0.0,
            max_lag_s: 0.0,
            base: None,
            last_esp_ms: None,
            active: false,
            last_warning: None,
        }
    }

    /// Czas ramki (s od 1970) i czas ESP32 (ms) -> Some((lag_s, active)) albo None.
    pub fn update(&mut self, t: f64, esp_ms: i64) -> Option<(f64, bool)> {
        let offset = t - esp_ms as f64 / 1000.0;
        let restarted = match (self.base, self.last_esp_ms) {
            (None, _) => true,
            (Some(_), Some(last)) => esp_ms < last,
            (Some(_), None) => false,
        };
        if restarted {
            self.base = Some(offset);
        }
        self.last_esp_ms = Some(esp_ms);
        let base = self.base.map_or(offset, |b| b.min(offset));
        self.base = Some(base);
        self.lag_s = offset - base;
        self.max_lag_s = self.max_lag_s.max(self.lag_s);
        if self.lag_s > self.warning_s {
            let repeat = self.last_warning.is_none_or(|w| t - w >= self.repeat_s);
            if !self.active || repeat {
                self.active = true;
                self.last_warning = Some(t);
                return Some((self.lag_s, true));
            }
        } else if self.active && self.lag_s < self.warning_s / 2.0 {
            self.active = false;
            return Some((self.lag_s, false));
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct PipelineOptions {
    /// czas na wyjscie z pokoju
    pub calibration_delay_s: f64,
    /// czas pomiaru pustego pokoju
    pub calibration_s: f64,
    /// budowac migawki dla panelu (PipelineHandle::snapshot)
    pub keep_snapshots: bool,
    /// ile ostatnich ramek trzymac (pliki zdarzen)
    pub recent_frames: usize,
    /// false = znaczniki kalibracji z wejscia sa tylko odnotowane (ocena z zewnetrzna kalibracja)
    pub follow_calibration_entries: bool,
}

impl Default for PipelineOptions {
    fn default() -> PipelineOptions {
        PipelineOptions {
            calibration_delay_s: 10.0,
            calibration_s: 30.0,
            keep_snapshots: false,
            recent_frames: 1000,
            follow_calibration_entries: true,
        }
    }
}

/// Obserwator ramek: wolany po kazdej sparsowanej ramce CSI (w watku potoku).
pub type Observer = Box<dyn FnMut(&Observation) + Send>;

/// Kontekst oraz sekcje filtrow i detektorow pliku kalibracji.
type CalibrationSections = (CalibrationContext, Map<String, Value>, Map<String, Value>);

/// Trwajaca kalibracja.
struct CalibrationRun {
    started: f64,
    collect_from: f64,
    frames: Vec<Frame>,
}

/// Stan wspolny potoku i jego uchwytow.
struct Shared {
    commands: Mutex<VecDeque<Command>>,
    stop: AtomicBool,
    running: AtomicBool,
    snapshot: Mutex<Option<Arc<Snapshot>>>,
    clock: Mutex<Option<Clock>>,
    last_time: Mutex<Option<f64>>,
}

impl Shared {
    fn clock(&self) -> f64 {
        let clock = self.clock.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(clock) = clock {
            return clock.now();
        }
        if let Some(t) = *self.last_time.lock().unwrap_or_else(|p| p.into_inner()) {
            return t;
        }
        formats::now()
    }
}

fn publish_to(bus: &mut EventBus, recent: &VecDeque<Frame>, label: Option<&str>, event: Event) {
    bus.publish(event, &BusContext { recent_frames: recent, label });
}

pub struct Pipeline {
    pub filters: Vec<Box<dyn Filter>>,
    pub detectors: Vec<Box<dyn Detector>>,
    pub bus: EventBus,
    pub options: PipelineOptions,
    /// ustawic przed run()
    pub recorder: Option<Arc<RecordingWriter>>,
    pub label: Option<String>,
    pub label_time: Option<f64>,
    pub last_rssi: Option<i64>,
    pub last_time: Option<f64>,
    pub n_frames: u64,
    pub lag: ReceiveLag,
    pub recent_frames: VecDeque<Frame>,
    pub calibrated: bool,
    /// biezaca kalibracja
    pub calibration: Option<CalibrationFile>,
    pub source_id: String,
    source_arc: Arc<str>,
    run: Option<CalibrationRun>,
    observers: Vec<Observer>,
    shared: Arc<Shared>,
}

impl Pipeline {
    pub fn new(
        filters: Vec<Box<dyn Filter>>,
        detectors: Vec<Box<dyn Detector>>,
        bus: EventBus,
        options: PipelineOptions,
    ) -> Pipeline {
        Pipeline {
            filters,
            detectors,
            bus,
            recent_frames: VecDeque::with_capacity(options.recent_frames.min(4096)),
            options,
            recorder: None,
            label: None,
            label_time: None,
            last_rssi: None,
            last_time: None,
            n_frames: 0,
            lag: ReceiveLag::default(),
            calibrated: false,
            calibration: None,
            source_id: String::new(),
            source_arc: Arc::from(""),
            run: None,
            observers: Vec::new(),
            shared: Arc::new(Shared {
                commands: Mutex::new(VecDeque::new()),
                stop: AtomicBool::new(false),
                running: AtomicBool::new(false),
                snapshot: Mutex::new(None),
                clock: Mutex::new(None),
                last_time: Mutex::new(None),
            }),
        }
    }

    /// Uchwyt dla innych watkow (komendy, migawka, zegar, stop).
    pub fn handle(&self) -> PipelineHandle {
        PipelineHandle { shared: self.shared.clone() }
    }

    /// observer(&Observation) jest wolany po kazdej sparsowanej ramce CSI.
    pub fn add_observer(&mut self, observer: Observer) {
        self.observers.push(observer);
    }

    pub fn detector(&self, name: &str) -> Option<&dyn Detector> {
        self.detectors.iter().find(|d| d.name() == name).map(|d| d.as_ref())
    }

    /// Biezacy czas zrodla.
    pub fn clock(&self) -> f64 {
        self.shared.clock()
    }

    /// Przetwarza wpisy ze zrodla do jego konca albo do stop().
    pub fn run(&mut self, source: &mut dyn Source) {
        struct Running<'a>(&'a AtomicBool);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let shared = self.shared.clone();
        shared.running.store(true, Ordering::SeqCst);
        let _guard = Running(&shared.running);
        *shared.clock.lock().unwrap_or_else(|p| p.into_inner()) = Some(source.clock());
        self.source_id = source.source_id();
        self.drain_commands();
        loop {
            if self.stopped() {
                break;
            }
            match source.poll() {
                Poll::Entry(entry) => self.process_entry(entry),
                Poll::Idle => {}
                Poll::End => break,
            }
            self.drain_commands();
            if self.stopped() {
                break;
            }
        }
    }

    fn stopped(&self) -> bool {
        self.shared.stop.load(Ordering::SeqCst)
    }

    /// Wykonuje komendy z kolejki (stemplowane biezacym czasem zrodla).
    pub fn drain_commands(&mut self) {
        loop {
            let command = self.shared.commands.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
            let Some(command) = command else {
                return;
            };
            let entry = formats::entry_for_command(&command, self.clock());
            self.process_entry(entry);
        }
    }

    /// Jeden wpis: zapis do nagrania, potem przetworzenie.
    pub fn process_entry(&mut self, entry: Entry) {
        let entry = Entry { payload: formats::sanitize(&entry.payload), ..entry };
        if let Some(rec) = &self.recorder {
            rec.write(&entry);
        }
        self.last_time = Some(entry.time);
        *self.shared.last_time.lock().unwrap_or_else(|p| p.into_inner()) = Some(entry.time);
        match entry.kind {
            EntryKind::Raw => self.handle_raw(&entry),
            EntryKind::Label => self.handle_label(&entry),
            EntryKind::Mark => self.handle_mark(&entry),
            EntryKind::Other(_) => {}
        }
        if self.options.keep_snapshots {
            let snapshot = Arc::new(self.build_snapshot());
            *self.shared.snapshot.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot);
        }
    }

    fn publish(&mut self, event: Event) {
        publish_to(&mut self.bus, &self.recent_frames, self.label.as_deref(), event);
    }

    // ------------------------------------------------------------- wpisy

    fn handle_raw(&mut self, entry: &Entry) {
        let line = entry.payload.trim();
        if line.starts_with("CSI,") {
            match formats::parse_csi_line(line) {
                Err(error) => {
                    let line = line.to_string();
                    self.publish(Event::new(entry.time, PIPELINE, EventData::ParseError { error, line }));
                }
                Ok((esp_ms, values, amplitudes)) => {
                    if *self.source_arc != *self.source_id {
                        self.source_arc = Arc::from(self.source_id.as_str());
                    }
                    let frame = Frame::new(entry.time, self.source_arc.clone(), esp_ms, values, amplitudes);
                    self.handle_frame(frame);
                }
            }
        } else if line.starts_with("RSSI,") {
            if let Some(rssi) = formats::parse_rssi_line(line) {
                self.last_rssi = Some(rssi);
            }
        } else if !line.is_empty() {
            let line = line.to_string();
            self.publish(Event::new(entry.time, PIPELINE, EventData::DeviceLog { line }));
        }
    }

    fn handle_label(&mut self, entry: &Entry) {
        let label = entry.payload.trim().to_string();
        let previous = self.label.clone();
        let changed = previous.as_deref() != Some(label.as_str());
        if changed {
            self.label = Some(label.clone());
            self.label_time = Some(entry.time);
        }
        let recorded = self.recorder.is_some();
        self.publish(Event::new(entry.time, PIPELINE, EventData::Label { label, previous, changed, recorded }));
    }

    fn handle_mark(&mut self, entry: &Entry) {
        let (name, data) = formats::split_mark(&entry.payload);
        if name == formats::MARK_CALIBRATION_START {
            self.start_calibration(entry.time);
        } else if name == formats::MARK_CALIBRATION_LOADED && self.options.follow_calibration_entries {
            self.load_calibration_entry(entry.time, data);
        } else {
            self.publish(Event::new(entry.time, RECORDING, EventData::RecordedMark { name, data }));
        }
    }

    fn handle_frame(&mut self, frame: Frame) {
        self.n_frames += 1;
        self.recent_frames.push_back(frame.clone());
        while self.recent_frames.len() > self.options.recent_frames.max(1) {
            self.recent_frames.pop_front();
        }
        if let Some((lag_s, active)) = self.lag.update(frame.time, frame.esp_ms) {
            self.publish(Event::new(frame.time, PIPELINE, EventData::SerialLag { lag_s, active }));
        }
        let mut accepted = false;
        let calibrating = self.run.is_some();
        if calibrating {
            self.collect(&frame);
        } else {
            // Detektory bez kalibracji dostaja surowa ramke zawsze, tylko nie w
            // czasie kalibracji (wtedy czlowiek wychodzi z pokoju).
            for det in self.detectors.iter_mut() {
                if !det.requires_calibration() {
                    for event in det.process(&frame) {
                        publish_to(&mut self.bus, &self.recent_frames, self.label.as_deref(), event);
                    }
                }
            }
        }
        if !calibrating && self.calibrated {
            let mut current = Some(frame.clone());
            for flt in self.filters.iter_mut() {
                current = match current {
                    Some(f) => flt.apply(&f),
                    None => break,
                };
            }
            if let Some(f) = current {
                accepted = true;
                for det in self.detectors.iter_mut() {
                    if !det.requires_calibration() {
                        continue;
                    }
                    for event in det.process(&f) {
                        publish_to(&mut self.bus, &self.recent_frames, self.label.as_deref(), event);
                    }
                }
            }
        }
        if !self.observers.is_empty() {
            let detectors: BTreeMap<String, _> =
                self.detectors.iter().map(|d| (d.name().to_string(), d.snapshot())).collect();
            let obs = Observation {
                frame,
                label: self.label.clone(),
                label_time: self.label_time,
                calibrating: self.run.is_some(),
                accepted,
                detectors,
            };
            for observer in self.observers.iter_mut() {
                observer(&obs);
            }
        }
    }

    // --------------------------------------------------------- kalibracja

    fn start_calibration(&mut self, t: f64) {
        let delay = self.options.calibration_delay_s;
        let duration = self.options.calibration_s;
        let follow = self.options.follow_calibration_entries;
        if follow {
            self.run = Some(CalibrationRun { started: t, collect_from: t + delay, frames: Vec::new() });
            self.reset_calibration();
            for det in self.detectors.iter_mut() {
                det.begin_calibration();
            }
        }
        self.publish(Event::new(t, PIPELINE, EventData::CalibrationStarted {
            delay_s: delay,
            duration_s: duration,
            collect_from: t + delay,
            excluded_until: t + delay + duration,
            ignored: !follow,
        }));
    }

    fn reset_calibration(&mut self) {
        self.calibrated = false;
        self.calibration = None;
        for flt in self.filters.iter_mut() {
            flt.reset();
        }
    }

    fn collect(&mut self, frame: &Frame) {
        let Some(run) = self.run.as_mut() else {
            return;
        };
        if frame.time < run.collect_from {
            return; // jeszcze czas na wyjscie z pokoju
        }
        run.frames.push(frame.clone());
        if frame.time - run.collect_from < self.options.calibration_s {
            return;
        }
        let Some(run) = self.run.take() else {
            return;
        };
        match self.calibrate_on(&run.frames, run.collect_from, frame.time) {
            Err(reason) => {
                self.publish(Event::new(frame.time, PIPELINE, EventData::CalibrationFailed { reason, load: false }));
            }
            Ok(calibration) => {
                let summary = self.describe();
                self.publish(Event::new(frame.time, PIPELINE, EventData::CalibrationFinished {
                    calibration,
                    summary,
                    file: None,
                }));
            }
        }
    }

    fn calibrate_components(
        &mut self,
        frames: &[Frame],
        collect_from: f64,
        end: f64,
    ) -> Result<CalibrationSections, String> {
        let duration = end - collect_from;
        if frames.is_empty() {
            return Err("Brak pakietow w czasie kalibracji".into());
        }
        if duration.is_nan() || duration <= 0.0 {
            return Err("Za krotki czas kalibracji".into());
        }
        let mut ctx = CalibrationContext {
            collect_from,
            end,
            duration_s: duration,
            n_frames: frames.len(),
            rate: frames.len() as f64 / duration,
            min_frames: 0,
        };
        ctx.min_frames = self
            .detectors
            .iter()
            .filter(|d| d.requires_calibration())
            .map(|d| d.min_calibration_frames(&ctx))
            .max()
            .unwrap_or(0);
        let mut filter_sections = Map::new();
        let mut current: Vec<Frame> = frames.to_vec();
        for flt in self.filters.iter_mut() {
            let section = flt.calibrate(&current, &ctx)?;
            filter_sections.insert(flt.name().to_string(), section);
            current = current.iter().filter_map(|f| flt.apply(f)).collect();
        }
        let mut detector_sections = Map::new();
        for det in self.detectors.iter_mut() {
            if !det.requires_calibration() {
                continue;
            }
            let section = det.calibrate(&current, &ctx)?;
            detector_sections.insert(det.name().to_string(), section);
        }
        Ok((ctx, filter_sections, detector_sections))
    }

    /// Kalibruje filtry, potem detektory na podanych ramkach z pustego pokoju.
    /// Err: z tych danych nie da sie skalibrowac (potok zostaje bez kalibracji).
    pub fn calibrate_on(&mut self, frames: &[Frame], collect_from: f64, end: f64) -> Result<CalibrationFile, String> {
        let (ctx, filters, detectors) = match self.calibrate_components(frames, collect_from, end) {
            Ok(sections) => sections,
            Err(e) => {
                self.reset_calibration();
                for det in self.detectors.iter_mut() {
                    det.calibration_failed();
                }
                return Err(e);
            }
        };
        let calibration = CalibrationFile {
            format: formats::CALIBRATION_FORMAT.to_string(),
            version: formats::CALIBRATION_VERSION,
            created: Some(formats::iso_from_timestamp(end)),
            context: json!({
                "collect_from": collect_from, "end": end, "duration_s": ctx.duration_s,
                "n_frames": ctx.n_frames, "rate": ctx.rate,
            }),
            filters,
            detectors,
            extra: Map::new(),
        };
        self.calibration = Some(calibration.clone());
        self.calibrated = true;
        Ok(calibration)
    }

    /// Uzywa gotowej kalibracji od razu, bez zapisu do nagrania
    /// (na zywo: PipelineHandle::load_calibration, ktore trafia do nagrania).
    pub fn apply_calibration(&mut self, calibration: CalibrationFile) -> Result<CalibrationFile, String> {
        let calibration = formats::normalize_calibration(&serde_json::to_value(&calibration).map_err(|e| e.to_string())?)?;
        self.run = None;
        let result = (|| -> Result<(), String> {
            for flt in self.filters.iter_mut() {
                let section = calibration.filters.get(flt.name());
                let empty = Value::Object(Map::new());
                let section = match section {
                    None | Some(Value::Null) => &empty,
                    Some(Value::Object(m)) if m.is_empty() => &empty,
                    Some(s) => s,
                };
                flt.load_calibration(section)?;
            }
            for det in self.detectors.iter_mut() {
                if !det.requires_calibration() {
                    continue;
                }
                let section = calibration
                    .detectors
                    .get(det.name())
                    .ok_or_else(|| format!("kalibracja nie ma sekcji detektora '{}'", det.name()))?;
                det.load_calibration(section)?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.reset_calibration();
            for det in self.detectors.iter_mut() {
                det.calibration_failed();
            }
            return Err(e);
        }
        self.calibration = Some(calibration.clone());
        self.calibrated = true;
        Ok(calibration)
    }

    fn load_calibration_entry(&mut self, t: f64, data: Option<Value>) {
        let data = data.unwrap_or(Value::Null);
        let path = data.get("plik").and_then(Value::as_str).map(str::to_string);
        let calibration = data.get("kalibracja").cloned().unwrap_or(Value::Null);
        let result = formats::normalize_calibration(&calibration).and_then(|c| self.apply_calibration(c));
        match result {
            Err(e) => {
                let reason = format!("Nie udalo sie wczytac kalibracji: {e}");
                self.publish(Event::new(t, PIPELINE, EventData::CalibrationFailed { reason, load: true }));
            }
            Ok(calibration) => {
                self.publish(Event::new(t, PIPELINE, EventData::CalibrationLoaded { path, calibration }));
            }
        }
    }

    fn describe(&self) -> Vec<(String, String)> {
        let mut summary = Vec::new();
        for flt in &self.filters {
            let text = flt.describe();
            if !text.is_empty() {
                summary.push((flt.name().to_string(), text));
            }
        }
        for det in &self.detectors {
            let text = det.describe();
            if !text.is_empty() {
                summary.push((det.name().to_string(), text));
            }
        }
        summary
    }

    // ------------------------------------------------------------ migawka

    fn build_snapshot(&self) -> Snapshot {
        let detectors = self
            .detectors
            .iter()
            .map(|d| (d.name().to_string(), DetectorStatus { snapshot: d.snapshot(), calibrated: d.calibrated() }))
            .collect();
        Snapshot {
            time: self.last_time,
            label: self.label.clone(),
            recording: self.recorder.is_some(),
            calibrated: self.calibrated,
            calibration_run: self
                .run
                .as_ref()
                .map(|r| (r.started, r.collect_from, r.collect_from + self.options.calibration_s)),
            detectors,
            n_frames: self.n_frames,
            last_rssi: self.last_rssi,
        }
    }
}

/// Uchwyt potoku dla innych watkow (panel, linia polecen). Tani do klonowania.
#[derive(Clone)]
pub struct PipelineHandle {
    shared: Arc<Shared>,
}

impl PipelineHandle {
    pub fn request_calibration(&self) {
        self.submit(Command::StartCalibration);
    }

    pub fn set_label(&self, label: &str) {
        self.submit(Command::SetLabel(label.to_string()));
    }

    pub fn load_calibration(&self, data: CalibrationFile, path: Option<String>) {
        self.submit(Command::LoadCalibration { data, path });
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.shared.stop.load(Ordering::SeqCst)
    }

    /// true, dopoki Pipeline::run() przetwarza zrodlo (panel: "zrodlo zakonczone").
    pub fn running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    /// Ostatnia migawka (tylko gdy PipelineOptions::keep_snapshots).
    pub fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.shared.snapshot.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Biezacy czas zrodla (dla komend i panelu); przed run(): ostatni wpis albo formats::now().
    pub fn clock(&self) -> f64 {
        self.shared.clock()
    }
}

impl CommandSink for PipelineHandle {
    fn submit(&self, command: Command) {
        self.shared.commands.lock().unwrap_or_else(|p| p.into_inner()).push_back(command);
    }
}
