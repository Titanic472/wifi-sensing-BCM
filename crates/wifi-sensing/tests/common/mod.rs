//! Pomocnicze funkcje testow: szybkie (bez czasu rzeczywistego) budowanie
//! wpisow jak z przebiegu na zywo (port tests/recordings.py) i zrodla z listy.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rand::{Rng, SeedableRng};
use rand_pcg::Pcg64;
use serde_json::{json, Value};
use wifi_sensing::config::Config;
use wifi_sensing::formats::{self, round6, RecordingWriter};
use wifi_sensing::model::{CalibrationFile, Command, CommandSink, Entry, EntryKind};
use wifi_sensing::pipeline::PipelineHandle;
use wifi_sensing::simulator::{SyntheticCsi, SyntheticLineStream, EMPTY, MOTION, STATIC};
use wifi_sensing::sources::{Clock, Closer, Poll, Source};

pub const T0: f64 = 1_796_000_000.0;

pub fn zero_line() -> String {
    format!("CSI,0,{}", vec!["0"; 128].join(","))
}

pub fn default_segments() -> Vec<(f64, String)> {
    vec![
        (0.0, EMPTY.into()),
        (28.0, MOTION.into()),
        (40.0, STATIC.into()),
        (52.0, MOTION.into()),
        (60.0, EMPTY.into()),
    ]
}

pub fn segments(list: &[(f64, &str)]) -> Vec<(f64, String)> {
    list.iter().map(|(t, s)| (*t, s.to_string())).collect()
}

/// Komenda w budowanych wpisach.
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Cmd {
    Label(String),
    Calibrate,
    Load(CalibrationFile),
}

pub fn command_entry(t: f64, cmd: &Cmd) -> Entry {
    let c = match cmd {
        Cmd::Label(l) => Command::SetLabel(l.clone()),
        Cmd::Calibrate => Command::StartCalibration,
        Cmd::Load(c) => Command::LoadCalibration { data: c.clone(), path: Some("test.json".into()) },
    };
    formats::entry_for_command(&c, t)
}

/// Lista wpisow jak z przebiegu na zywo (czas wirtualny + jitter, do mikrosekund).
pub fn build_entries(
    segments: &[(f64, String)],
    duration_s: f64,
    seed: u64,
    extras: bool,
    commands: &[(f64, Cmd)],
) -> Vec<Entry> {
    let gen = SyntheticCsi::new(segments, seed, 10.0).unwrap();
    let mut stream = SyntheticLineStream::new(gen, extras, seed);
    let mut rng = Pcg64::seed_from_u64(seed + 77);
    let mut pending: Vec<(f64, Cmd)> = commands.to_vec();
    pending.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut pending = std::collections::VecDeque::from(pending);
    let mut entries = Vec::new();
    let mut last = T0;
    for (tv, line) in stream.lines_until(duration_s) {
        let mut t = round6(T0 + tv + rng.gen_range(0.0..0.003));
        if t < last {
            t = last;
        }
        while pending.front().is_some_and(|(c, _)| *c <= tv) {
            let (c_t, cmd) = pending.pop_front().unwrap();
            entries.push(command_entry(round6(T0 + c_t), &cmd));
        }
        entries.push(Entry::new(t, EntryKind::Raw, line));
        last = t;
    }
    entries
}

pub fn write_recording(path: &Path, entries: &[Entry], metadata: Value) -> PathBuf {
    let w = RecordingWriter::create(path, &metadata, None).unwrap();
    for e in entries {
        w.write(e);
    }
    w.close();
    path.to_path_buf()
}

pub fn make_cfg(delay: f64, duration: f64) -> Config {
    let mut cfg = Config::default();
    cfg.calibration.delay_s = delay;
    cfg.calibration.duration_s = duration;
    cfg
}

/// Zrodlo z listy wpisow; zegar = ostatni wpis.
pub struct VecSource {
    entries: Vec<Entry>,
    next: usize,
    last: Arc<Mutex<f64>>,
    closer: Closer,
}

impl VecSource {
    pub fn new(entries: Vec<Entry>) -> VecSource {
        let first = entries.first().map_or(0.0, |e| e.time);
        VecSource { entries, next: 0, last: Arc::new(Mutex::new(first)), closer: Closer::default() }
    }
}

impl Source for VecSource {
    fn poll(&mut self) -> Poll {
        if self.closer.is_closed() {
            return Poll::End;
        }
        match self.entries.get(self.next) {
            Some(e) => {
                self.next += 1;
                *self.last.lock().unwrap() = e.time;
                Poll::Entry(e.clone())
            }
            None => Poll::End,
        }
    }
    fn source_id(&self) -> String {
        "test".into()
    }
    fn clock(&self) -> Clock {
        let last = self.last.clone();
        Clock::new(move || *last.lock().unwrap())
    }
    fn closer(&self) -> Closer {
        self.closer.clone()
    }
}

/// Wpisy z listy; po wpisie nr i "panel" wysyla komendy z script[i]
/// (wykonane po nastepnym wpisie, jak w wersji Python).
pub struct ScriptedSource {
    entries: Vec<Entry>,
    handle: PipelineHandle,
    script: HashMap<usize, Vec<Command>>,
    next: usize,
    last: Arc<Mutex<f64>>,
    closer: Closer,
}

impl ScriptedSource {
    pub fn new(entries: Vec<Entry>, handle: PipelineHandle, script: HashMap<usize, Vec<Command>>) -> ScriptedSource {
        let first = entries[0].time;
        ScriptedSource { entries, handle, script, next: 0, last: Arc::new(Mutex::new(first)), closer: Closer::default() }
    }
}

impl Source for ScriptedSource {
    fn poll(&mut self) -> Poll {
        if self.next > 0 {
            for c in self.script.get(&(self.next - 1)).cloned().unwrap_or_default() {
                self.handle.submit(c);
            }
        }
        match self.entries.get(self.next) {
            Some(e) => {
                self.next += 1;
                *self.last.lock().unwrap() = e.time;
                Poll::Entry(e.clone())
            }
            None => Poll::End,
        }
    }
    fn source_id(&self) -> String {
        "scripted".into()
    }
    fn clock(&self) -> Clock {
        let last = self.last.clone();
        Clock::new(move || round6(*last.lock().unwrap() + 0.0004))
    }
    fn closer(&self) -> Closer {
        self.closer.clone()
    }
}

pub fn calibration_example() -> CalibrationFile {
    formats::normalize_calibration(&json!({
        "format": formats::CALIBRATION_FORMAT, "version": formats::CALIBRATION_VERSION,
        "created": "2026-12-01T12:00:00", "context": {"rate": 10.2},
        "filters": {"subcarrier_mask": {"length": 4, "mask": [0, 1, 1, 0]},
                    "agc_normalization": {}},
        "detectors": {"presence": {
            "window": 10, "step": 2, "profile": [1.1, 0.9], "std": [0.1, 0.2],
            "motion_threshold": 0.03, "deviation_threshold": 0.4,
            "packets_per_s": 10.2, "n_frames": 201}},
    }))
    .unwrap()
}
