//! Interfejs detektora i rejestr detektorow.
//!
//! Detektor dostaje ramki po filtrach i zwraca liste zdarzen. Nie robi I/O i nie
//! czyta zegara: czas bierze z ramek. Kalibracja jest sterowana przez potok.

pub mod presence;

use serde_json::{Map, Value};

use crate::model::{CalibrationContext, DetectorSnapshot, Event, Frame};

/// Nazwy detektorow w rejestrze (klucze [detectors] enabled).
pub const DETECTOR_NAMES: [&str; 1] = ["presence"];

/// Interfejs detektora.
pub trait Detector: Send {
    fn name(&self) -> &'static str;
    /// false = detektor nie wymaga kalibracji: potok daje mu surowe ramki (przed
    /// filtrami) takze bez kalibracji, pomija go przy kalibracji i w pliku kalibracji.
    fn requires_calibration(&self) -> bool {
        true
    }
    /// Parametry z konfiguracji (zapisywane w nagraniu i wynikach).
    fn params(&self) -> Map<String, Value>;
    fn calibrated(&self) -> bool;
    /// Zaczyna sie (ponowna) kalibracja: zapomnij kalibracje i stan.
    fn begin_calibration(&mut self) {}
    /// Minimalna liczba ramek kalibracyjnych przy tempie `ctx.rate`.
    fn min_calibration_frames(&self, _ctx: &CalibrationContext) -> usize {
        0
    }
    /// Kalibracja na ramkach z pustego pokoju (juz po filtrach) -> sekcja pliku kalibracji.
    fn calibrate(&mut self, frames: &[Frame], ctx: &CalibrationContext) -> Result<Value, String>;
    /// Kalibracja (tego albo innego elementu) sie nie udala.
    fn calibration_failed(&mut self) {}
    /// Wczytuje sekcje zwrocona wczesniej przez calibrate().
    fn load_calibration(&mut self, data: &Value) -> Result<(), String>;
    fn calibration_dict(&self) -> Value {
        Value::Object(Map::new())
    }
    /// Krotki opis kalibracji do konsoli.
    fn describe(&self) -> String {
        String::new()
    }
    /// Ramka po filtrach -> lista zdarzen (zwykle pusta).
    fn process(&mut self, frame: &Frame) -> Vec<Event>;
    /// Biezacy stan (bez historii).
    fn snapshot(&self) -> DetectorSnapshot;
}

/// Detektor z rejestru; Err dla nieznanej nazwy albo zlych parametrow.
pub fn build_detector(name: &str, params: &Map<String, Value>) -> Result<Box<dyn Detector>, String> {
    match name {
        "presence" => Ok(Box::new(presence::PresenceDetector::from_params(params)?)),
        _ => {
            let mut names = DETECTOR_NAMES.to_vec();
            names.sort();
            Err(format!("nieznany detektor '{name}' (dostepne: {})", names.join(", ")))
        }
    }
}
