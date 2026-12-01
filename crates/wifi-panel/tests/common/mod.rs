//! Wspolne atrapy i prosty klient HTTP dla testow panelu.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wifi_panel::bridge::PipelineView;
use wifi_sensing::model::{
    Command, CommandSink, DetectorSnapshot, DetectorStatus, Frame, Observation, Snapshot, State,
};

pub struct FakeView {
    pub snapshot: Mutex<Option<Arc<Snapshot>>>,
    pub now: Mutex<f64>,
    pub running: AtomicBool,
}

impl FakeView {
    pub fn new(snapshot: Option<Snapshot>, now: f64) -> Arc<FakeView> {
        Arc::new(FakeView {
            snapshot: Mutex::new(snapshot.map(Arc::new)),
            now: Mutex::new(now),
            running: AtomicBool::new(true),
        })
    }
}

impl PipelineView for FakeView {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.snapshot.lock().unwrap().clone()
    }
    fn clock(&self) -> f64 {
        *self.now.lock().unwrap()
    }
    fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub struct FakeCommands {
    pub sent: Mutex<Vec<Command>>,
}

impl CommandSink for FakeCommands {
    fn submit(&self, command: Command) {
        self.sent.lock().unwrap().push(command);
    }
}

pub fn snapshot() -> Snapshot {
    let mut detectors = BTreeMap::new();
    detectors.insert(
        "presence".to_string(),
        DetectorStatus {
            snapshot: DetectorSnapshot { state: State::Empty, motion_score: 0.2, deviation_score: 0.3 },
            calibrated: true,
        },
    );
    Snapshot {
        time: Some(0.0),
        label: None,
        recording: false,
        calibrated: true,
        calibration_run: None,
        detectors,
        n_frames: 1,
        last_rssi: Some(-50),
    }
}

pub fn observation(t: f64, motion: f64, deviation: f64, state: State, accepted: bool, n: usize) -> Observation {
    let amplitudes: Vec<f64> = (0..n).map(|i| i as f64 * 10.0).collect();
    let mut detectors = BTreeMap::new();
    detectors.insert(
        "presence".to_string(),
        DetectorSnapshot { state, motion_score: motion, deviation_score: deviation },
    );
    Observation {
        frame: Frame::new(t, Arc::from("test"), 0, Vec::new(), amplitudes),
        label: None,
        label_time: None,
        calibrating: false,
        accepted,
        detectors,
    }
}

pub fn obs(t: f64) -> Observation {
    observation(t, 0.5, 0.4, State::Empty, true, 8)
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Jedno zadanie HTTP/1.1 z Connection: close (odpowiedz do konca polaczenia).
pub fn request(addr: SocketAddr, method: &str, path: &str, body: &[u8], headers: &[(&str, &str)]) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if method == "POST" {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("brak naglowkow");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status: u16 = lines.next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    HttpResponse { status, headers, body: raw[split + 4..].to_vec() }
}

pub fn get(addr: SocketAddr, path: &str) -> HttpResponse {
    request(addr, "GET", path, b"", &[])
}

/// Otwiera strumien SSE: (naglowki odpowiedzi, czytnik linii).
pub fn open_stream(addr: SocketAddr, path: &str) -> (String, BufReader<TcpStream>) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        head.push_str(&line);
    }
    (head, reader)
}

/// Nastepna linia "data: ..." ze strumienia (bez prefiksu).
pub fn next_data(reader: &mut BufReader<TcpStream>) -> String {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "strumien sie skonczyl");
        if let Some(data) = line.trim_end().strip_prefix("data: ") {
            return data.to_string();
        }
    }
}
