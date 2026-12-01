//! Zrodla wpisow dla potoku: port szeregowy, nagranie, symulator.

use std::collections::VecDeque;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::formats::{now, read_recording, round6};
use crate::model::{Entry, EntryKind};
use crate::simulator::{SyntheticCsi, SyntheticLineStream};
use crate::Log;

/// Wynik jednego odczytu ze zrodla.
#[derive(Clone, Debug, PartialEq)]
pub enum Poll {
    Entry(Entry),
    /// chwilowo brak danych (potok wykona komendy i zapyta znowu)
    Idle,
    /// koniec zrodla (albo zamkniete)
    End,
}

/// Biezacy czas zrodla (s od 1970); mozna go czytac z innych watkow.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> f64 + Send + Sync>);

impl Clock {
    pub fn new(f: impl Fn() -> f64 + Send + Sync + 'static) -> Clock {
        Clock(Arc::new(f))
    }
    pub fn now(&self) -> f64 {
        (self.0)()
    }
}

/// Zamyka zrodlo z innego watku (konczy iteracje).
#[derive(Clone, Debug, Default)]
pub struct Closer(Arc<AtomicBool>);

impl Closer {
    pub fn close(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_closed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Zrodlo wpisow. Potok wola `poll()` w petli w swoim watku.
pub trait Source: Send {
    fn poll(&mut self) -> Poll;
    fn source_id(&self) -> String;
    fn clock(&self) -> Clock;
    fn closer(&self) -> Closer;
    /// Port szeregowy (metadane nagrania).
    fn port(&self) -> Option<String> {
        None
    }
    fn baudrate(&self) -> Option<u32> {
        None
    }
}

/// Nie da sie otworzyc zrodla (komunikat jest gotowy do wypisania).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceError(pub String);

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SourceError {}

/// [(urzadzenie, opis), ...]
pub fn list_serial_ports() -> Vec<(String, String)> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    ports
        .into_iter()
        .map(|p| {
            let description = match p.port_type {
                serialport::SerialPortType::UsbPort(info) => {
                    let parts: Vec<String> = [info.product, info.manufacturer].into_iter().flatten().collect();
                    if parts.is_empty() {
                        format!("USB {:04x}:{:04x}", info.vid, info.pid)
                    } else {
                        parts.join(" - ")
                    }
                }
                serialport::SerialPortType::PciPort => "PCI".to_string(),
                serialport::SerialPortType::BluetoothPort => "Bluetooth".to_string(),
                serialport::SerialPortType::Unknown => "n/a".to_string(),
            };
            (p.port_name, description)
        })
        .collect()
}

/// Linie z odbiornika ESP32 przez port szeregowy.
pub struct SerialSource {
    port: String,
    baudrate: u32,
    conn: Box<dyn serialport::SerialPort>,
    log: Log,
    closer: Closer,
    buffer: Vec<u8>,
    last_data: Instant,
    first_line: bool,
    silence_warning: Duration,
}

impl SerialSource {
    pub fn open(port: &str, baudrate: u32, log: Log) -> Result<SerialSource, SourceError> {
        let conn = serialport::new(port, baudrate).timeout(Duration::from_secs(1)).open().map_err(|e| {
            SourceError(format!(
                "[BLAD] Nie udalo sie polaczyc z {port}: {e}\n\
                 Sprawdz:\n\
                 1. Czy port jest poprawny (Windows: COM3, Linux: /dev/ttyUSB0, macOS: \
                 /dev/cu.SLAB_USBtoUART); liste pokazuje polecenie monitor bez --port\n\
                 2. Czy sa zainstalowane sterowniki USB-UART (CP210x)\n\
                 3. Czy port nie jest zajety przez inny program (np. monitor portu)"
            ))
        })?;
        log(&format!("[OK] Polaczono z {port}, predkosc {baudrate}"));
        Ok(SerialSource {
            port: port.to_string(),
            baudrate,
            conn,
            log,
            closer: Closer::default(),
            buffer: Vec::new(),
            last_data: Instant::now(),
            first_line: true,
            silence_warning: Duration::from_secs(5),
        })
    }

    /// Pelna linia z bufora (bez konca linii) albo None.
    fn take_line(&mut self) -> Option<Vec<u8>> {
        let pos = self.buffer.iter().position(|&b| b == b'\n')?;
        let mut line: Vec<u8> = self.buffer.drain(..=pos).collect();
        line.pop();
        Some(line)
    }
}

impl Source for SerialSource {
    fn poll(&mut self) -> Poll {
        loop {
            if self.closer.is_closed() {
                return Poll::End;
            }
            if let Some(raw) = self.take_line() {
                let t = now();
                let text = String::from_utf8_lossy(&raw);
                let line = text.trim_end_matches(['\r', '\n']).to_string();
                if line.trim().is_empty() {
                    continue;
                }
                self.last_data = Instant::now();
                if self.first_line {
                    self.first_line = false;
                    let short: String = line.trim().chars().take(60).collect();
                    (self.log)(&format!("[OK] Odebrano pierwsza linie z ESP32: {short}"));
                }
                return Poll::Entry(Entry::new(t, EntryKind::Raw, line));
            }
            let mut chunk = [0u8; 4096];
            match self.conn.read(&mut chunk) {
                Ok(n) if n > 0 => {
                    self.buffer.extend_from_slice(&chunk[..n]);
                }
                Ok(_) => return self.silence(),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return self.silence(),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    if !self.closer.is_closed() {
                        (self.log)(&format!("[BLAD] Utracono polaczenie z portem: {e}"));
                    }
                    return Poll::End;
                }
            }
        }
    }

    fn source_id(&self) -> String {
        format!("serial:{}", self.port)
    }

    fn clock(&self) -> Clock {
        Clock::new(now)
    }

    fn closer(&self) -> Closer {
        self.closer.clone()
    }

    fn port(&self) -> Option<String> {
        Some(self.port.clone())
    }

    fn baudrate(&self) -> Option<u32> {
        Some(self.baudrate)
    }
}

impl SerialSource {
    /// Timeout odczytu: ostrzezenie, jesli od dawna nic nie przychodzi.
    fn silence(&mut self) -> Poll {
        if self.last_data.elapsed() > self.silence_warning {
            (self.log)(&format!(
                "[UWAGA] Brak danych z portu od ponad {:.0} sekund",
                self.silence_warning.as_secs_f64()
            ));
            self.last_data = Instant::now();
        }
        Poll::Idle
    }
}

/// Wpisy z pliku nagrania, bez opoznien (czas pochodzi z pliku).
pub struct RecordingSource {
    pub path: PathBuf,
    pub metadata: Map<String, Value>,
    pub entries: Vec<Entry>,
    next: usize,
    last: Arc<Mutex<f64>>,
    closer: Closer,
}

impl RecordingSource {
    pub fn open(path: &Path) -> Result<RecordingSource, String> {
        let (metadata, entries) = read_recording(path)?;
        let first = entries.first().map_or(0.0, |e| e.time);
        Ok(RecordingSource {
            path: path.to_path_buf(),
            metadata,
            entries,
            next: 0,
            last: Arc::new(Mutex::new(first)),
            closer: Closer::default(),
        })
    }
}

impl Source for RecordingSource {
    fn poll(&mut self) -> Poll {
        if self.closer.is_closed() {
            return Poll::End;
        }
        let Some(entry) = self.entries.get(self.next) else {
            return Poll::End;
        };
        self.next += 1;
        *self.last.lock().unwrap_or_else(|p| p.into_inner()) = entry.time;
        Poll::Entry(entry.clone())
    }

    fn source_id(&self) -> String {
        let name = self.path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        format!("recording:{name}")
    }

    /// Czas ostatniego wpisu (komendy przy odtwarzaniu sa deterministyczne).
    fn clock(&self) -> Clock {
        let last = self.last.clone();
        Clock::new(move || *last.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn closer(&self) -> Closer {
        self.closer.clone()
    }
}

/// Parametry symulatora.
#[derive(Clone, Debug, PartialEq)]
pub struct SimulatorParams {
    pub scenario: Vec<(f64, String)>,
    pub seed: u64,
    pub packets_per_s: f64,
    /// RSSI, logi, inne dlugosci, uszkodzone linie
    pub extras: bool,
    /// etykiety ze scenariusza wpisywane automatycznie
    pub labels: bool,
    /// 1 = czas rzeczywisty, 0 = bez czekania
    pub speed: f64,
    /// koniec po tylu sekundach czasu symulacji (None = bez konca)
    pub duration_s: Option<f64>,
    /// czas startu (s od 1970); None = formats::now()
    pub start_time: Option<f64>,
}

/// Start symulatora: (czas startu s od 1970, chwila startu zegara monotonicznego).
#[derive(Clone)]
struct SimStart {
    cell: Arc<OnceLock<(f64, Instant)>>,
    start_time: Option<f64>,
}

impl SimStart {
    fn get(&self) -> (f64, Instant) {
        *self.cell.get_or_init(|| (self.start_time.unwrap_or_else(now), Instant::now()))
    }
}

/// Linie z generatora syntetycznego (demo bez sprzetu), czas wpisu = start +
/// czas wirtualny pakietu; speed>0 czeka w czasie rzeczywistym (przyspieszonym).
pub struct SimulatorSource {
    /// posortowany scenariusz
    pub scenario: Vec<(f64, String)>,
    stream: SyntheticLineStream,
    labels: bool,
    speed: f64,
    duration_s: Option<f64>,
    pending: VecDeque<(f64, String)>,
    out: VecDeque<Entry>,
    start: SimStart,
    last: Arc<Mutex<Option<f64>>>,
    closer: Closer,
}

impl SimulatorSource {
    pub fn new(params: SimulatorParams) -> Result<SimulatorSource, String> {
        let generator = SyntheticCsi::new(&params.scenario, params.seed, params.packets_per_s)?;
        let mut scenario = params.scenario.clone();
        scenario.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let speed = if params.speed.is_finite() && params.speed > 0.0 { params.speed } else { 0.0 };
        Ok(SimulatorSource {
            pending: if params.labels { scenario.iter().cloned().collect() } else { VecDeque::new() },
            scenario,
            stream: SyntheticLineStream::new(generator, params.extras, params.seed),
            labels: params.labels,
            speed,
            duration_s: params.duration_s,
            out: VecDeque::new(),
            start: SimStart { cell: Arc::new(OnceLock::new()), start_time: params.start_time },
            last: Arc::new(Mutex::new(None)),
            closer: Closer::default(),
        })
    }

    /// Czy etykiety ze scenariusza sa wpisywane automatycznie.
    pub fn auto_labels(&self) -> bool {
        self.labels
    }

    /// Nastepny gotowy wpis; czas linii RAW staje sie czasem zrodla (clock przy speed=0).
    fn pop_out(&mut self) -> Option<Entry> {
        let entry = self.out.pop_front()?;
        if entry.kind == EntryKind::Raw {
            *self.last.lock().unwrap_or_else(|p| p.into_inner()) = Some(entry.time);
        }
        Some(entry)
    }

    /// Czeka do chwili wirtualnej tv; false, gdy zrodlo zamknieto.
    fn sleep_until(&self, m0: Instant, tv: f64) -> bool {
        let target = m0 + Duration::from_secs_f64((tv / self.speed).max(0.0));
        while !self.closer.is_closed() {
            let now = Instant::now();
            if now >= target {
                return true;
            }
            std::thread::sleep((target - now).min(Duration::from_millis(100)));
        }
        false
    }
}

impl Source for SimulatorSource {
    fn poll(&mut self) -> Poll {
        if self.closer.is_closed() {
            return Poll::End;
        }
        if let Some(entry) = self.pop_out() {
            return Poll::Entry(entry);
        }
        let (t0, m0) = self.start.get();
        let rate = self.stream.packets_per_s();
        if let Some(d) = self.duration_s {
            let total = (d * rate) as u64;
            if !(self.stream.packet_index() < total || self.stream.has_queued()) {
                return Poll::End;
            }
        }
        let tv = self.stream.packet_index() as f64 / rate;
        if self.speed > 0.0 && !self.sleep_until(m0, tv) {
            return Poll::End;
        }
        while self.pending.front().is_some_and(|(start, _)| *start <= tv) {
            if let Some((start, state)) = self.pending.pop_front() {
                self.out.push_back(Entry::new(round6(t0 + start), EntryKind::Label, state));
            }
        }
        let (_, line) = self.stream.next_timed_line();
        self.out.push_back(Entry::new(round6(t0 + tv), EntryKind::Raw, line));
        match self.pop_out() {
            Some(entry) => Poll::Entry(entry),
            None => Poll::Idle,
        }
    }

    fn source_id(&self) -> String {
        "simulator".to_string()
    }

    fn clock(&self) -> Clock {
        let start = self.start.clone();
        let last = self.last.clone();
        let speed = self.speed;
        Clock::new(move || {
            let (t0, m0) = start.get();
            if speed > 0.0 {
                round6(t0 + m0.elapsed().as_secs_f64() * speed)
            } else {
                last.lock().unwrap_or_else(|p| p.into_inner()).unwrap_or(t0)
            }
        })
    }

    fn closer(&self) -> Closer {
        self.closer.clone()
    }
}
