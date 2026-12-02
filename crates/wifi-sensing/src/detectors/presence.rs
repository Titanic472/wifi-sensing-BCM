//! Wykrywanie obecnosci czlowieka na podstawie amplitud CSI.
//!
//! Detektor dostaje ramki juz po filtrach (maska podnosnych i normalizacja AGC),
//! czyli znormalizowane amplitudy aktywnych podnosnych.
//!
//! 1. Kalibracja na pustym pomieszczeniu: srednia i odchylenie amplitudy na
//!    kazdej podnosnej oraz rozklad cech, gdy nikogo nie ma -> progi.
//! 2. Na przesuwajacym sie oknie (domyslnie ok. 1 s pakietow) liczymy:
//!    - ruch: odporne odchylenie w czasie (MAD) na kazdej podnosnej, srednio,
//!    - odchylenie od pustego pokoju: roznica sredniego profilu w oknie
//!      i profilu z kalibracji, w jednostkach odchylenia z kalibracji.
//! 3. Ruch powyzej progu -> OBECNOSC_RUCH, w przeciwnym razie odchylenie
//!    powyzej progu -> OBECNOSC_BEZ_RUCHU, w przeciwnym razie PUSTO. Zmiana
//!    stanu wymaga kilku potwierdzen z rzedu (histereza).

use std::collections::VecDeque;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::Detector;
use crate::model::{CalibrationContext, DetectorSnapshot, Event, EventData, Frame, State, PRESENCE};
use crate::numeric;

/// Minimalne odchylenie na podnosnej (chroni przed dzieleniem przez ~0).
pub const MIN_STD: f64 = 1e-3;
/// Najmniejszy dopuszczalny prog
pub const MIN_THRESHOLD: f64 = 1e-6;
/// MAD * ta stala = odchylenie standardowe dla rozkladu normalnego
pub const MAD_TO_STD: f64 = 1.4826;

/// Odporne odchylenie w czasie na kazdej podnosnej: MAD * 1.4826.
pub fn robust_spread(window: &[&[f64]]) -> Vec<f64> {
    let median = numeric::column_median(window);
    let deviations: Vec<Vec<f64>> = window
        .iter()
        .map(|row| row.iter().zip(median.iter()).map(|(x, m)| (x - m).abs()).collect())
        .collect();
    let rows: Vec<&[f64]> = deviations.iter().map(|r| r.as_slice()).collect();
    numeric::column_median(&rows).into_iter().map(|m| MAD_TO_STD * m).collect()
}

/// Cechy jednego okna (pakiety x podnosne): (ruch, odchylenie_profilu).
pub fn compute_features(window: &[&[f64]], profile: &[f64], std: &[f64]) -> (f64, f64) {
    let motion = numeric::mean(&robust_spread(window));
    let mean = numeric::column_mean(window);
    let scaled: Vec<f64> =
        mean.iter().zip(profile.iter()).zip(std.iter()).map(|((m, p), s)| (m - p).abs() / s).collect();
    (motion, numeric::mean(&scaled))
}

/// Kalibracja detektora obecnosci (sekcja "presence" pliku kalibracji).
#[derive(Clone, Debug, PartialEq)]
pub struct PresenceCalibration {
    /// liczba pakietow w oknie analizy
    pub window: usize,
    /// co ile pakietow liczymy cechy
    pub step: usize,
    pub profile: Vec<f64>,
    pub std: Vec<f64>,
    pub motion_threshold: f64,
    pub deviation_threshold: f64,
    pub packets_per_s: f64,
    /// ile ramek weszlo do kalibracji
    pub n_frames: usize,
}

impl PresenceCalibration {
    pub fn to_value(&self) -> Value {
        json!({
            "window": self.window,
            "step": self.step,
            "profile": self.profile,
            "std": self.std,
            "motion_threshold": self.motion_threshold,
            "deviation_threshold": self.deviation_threshold,
            "packets_per_s": self.packets_per_s,
            "n_frames": self.n_frames,
        })
    }

    pub fn from_value(d: &Value) -> Result<PresenceCalibration, String> {
        let get = |k: &str| d.get(k).ok_or_else(|| format!("w kalibracji brakuje klucza '{k}'"));
        let num = |k: &str| -> Result<f64, String> {
            get(k)?.as_f64().ok_or_else(|| format!("{k}: oczekiwano liczby"))
        };
        let int = |k: &str| -> Result<usize, String> {
            let v = num(k)?;
            if v < 0.0 {
                return Err(format!("{k}: oczekiwano liczby nieujemnej"));
            }
            Ok(v as usize)
        };
        let arr = |k: &str| -> Result<Vec<f64>, String> {
            get(k)?
                .as_array()
                .ok_or_else(|| format!("{k}: oczekiwano listy"))?
                .iter()
                .map(|x| x.as_f64().ok_or_else(|| format!("{k}: oczekiwano liczb")))
                .collect()
        };
        let window = int("window")?;
        let step = int("step")?;
        let profile = arr("profile")?;
        let std = arr("std")?;
        if profile.len() != std.len() {
            return Err("profil i odchylenie maja rozne dlugosci".into());
        }
        Ok(PresenceCalibration {
            window,
            step,
            profile,
            std,
            motion_threshold: num("motion_threshold")?,
            deviation_threshold: num("deviation_threshold")?,
            packets_per_s: num("packets_per_s")?,
            n_frames: int("n_frames")?,
        })
    }
}

/// Detektor obecnosci: PUSTO / OBECNOSC_RUCH / OBECNOSC_BEZ_RUCHU.
#[derive(Clone, Debug)]
pub struct PresenceDetector {
    /// dlugosc okna analizy w sekundach
    pub window_s: f64,
    /// mnoznik progu ponad wartosci z pustego pokoju
    pub margin: f64,
    /// ktory percentyl cech z kalibracji przyjac za "szum"
    pub percentile: f64,
    /// ile ocen z rzedu musi wskazac nowy stan
    pub confirmations: i64,
    pub calibration: Option<PresenceCalibration>,
    pub state: State,
    /// ruch / prog_ruchu
    pub motion_score: f64,
    /// odchylenie / prog_odchylenia
    pub deviation_score: f64,
    window: VecDeque<Arc<Vec<f64>>>,
    since_eval: usize,
    candidate: Option<State>,
    candidate_count: i64,
    last_frame_time: Option<f64>,
}

impl Default for PresenceDetector {
    fn default() -> PresenceDetector {
        PresenceDetector::new(1.0, 1.5, 99.0, 3)
    }
}

impl PresenceDetector {
    pub fn new(window_s: f64, margin: f64, percentile: f64, confirmations: i64) -> PresenceDetector {
        PresenceDetector {
            window_s,
            margin,
            percentile,
            confirmations,
            calibration: None,
            state: State::NoCalibration,
            motion_score: 0.0,
            deviation_score: 0.0,
            window: VecDeque::new(),
            since_eval: 0,
            candidate: None,
            candidate_count: 0,
            last_frame_time: None,
        }
    }

    /// Detektor z parametrow konfiguracji ([detectors.presence]).
    pub fn from_params(params: &Map<String, Value>) -> Result<PresenceDetector, String> {
        let mut d = PresenceDetector::default();
        for (k, v) in params {
            let x = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse().ok(),
                _ => None,
            }
            .ok_or_else(|| format!("presence.{k}: oczekiwano liczby, jest {v}"))?;
            match k.as_str() {
                "window_s" => d.window_s = x,
                "margin" => d.margin = x,
                "percentile" => d.percentile = x,
                "confirmations" => d.confirmations = x.trunc() as i64,
                "history_len" => {}
                _ => return Err(format!("presence: nieznany parametr {k:?}")),
            }
        }
        Ok(d)
    }

    fn reset_window(&mut self) {
        self.window.clear();
        self.since_eval = 0;
        self.candidate = None;
        self.candidate_count = 0;
        self.motion_score = 0.0;
        self.deviation_score = 0.0;
        self.last_frame_time = None;
    }

    /// Dlugosc okna w pakietach przy danym tempie (round jak w Pythonie: do parzystej).
    pub fn window_frames(&self, rate: f64) -> usize {
        let w = (rate * self.window_s).round_ties_even();
        let w = if w.is_finite() && w > 0.0 { w as usize } else { 0 };
        w.max(5)
    }

    /// Zmienia stan dopiero po `confirmations` zgodnych ocenach z rzedu.
    fn hysteresis(&mut self, raw: State, t: f64) -> Option<Event> {
        if raw == self.state {
            self.candidate = None;
            self.candidate_count = 0;
            return None;
        }
        let same_candidate = self.candidate.is_some_and(|candidate| {
            candidate == raw
                || (self.state == State::Empty
                    && matches!(candidate, State::Motion | State::Static)
                    && matches!(raw, State::Motion | State::Static))
        });
        if !same_candidate {
            self.candidate = Some(raw);
            self.candidate_count = 0;
        } else if self.state == State::Empty && matches!(raw, State::Motion | State::Static) {
            // Presence can alternate between motion and static while still confirming entry.
            self.candidate = Some(raw);
        }
        self.candidate_count += 1;
        if self.candidate_count < self.confirmations {
            return None;
        }
        let previous = self.state;
        self.state = raw;
        self.candidate = None;
        self.candidate_count = 0;
        Some(Event::new(t, PRESENCE, EventData::StateChange {
            previous,
            state: raw,
            motion_score: self.motion_score,
            deviation_score: self.deviation_score,
            window: self.calibration.as_ref().map_or(0, |k| k.window),
        }))
    }
}

impl Detector for PresenceDetector {
    fn name(&self) -> &'static str {
        PRESENCE
    }

    fn params(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("window_s".into(), json!(self.window_s));
        m.insert("margin".into(), json!(self.margin));
        m.insert("percentile".into(), json!(self.percentile));
        m.insert("confirmations".into(), json!(self.confirmations));
        m
    }

    fn calibrated(&self) -> bool {
        self.calibration.is_some()
    }

    fn begin_calibration(&mut self) {
        self.calibration = None;
        self.state = State::Calibrating;
        self.reset_window();
    }

    fn min_calibration_frames(&self, ctx: &CalibrationContext) -> usize {
        3 * self.window_frames(ctx.rate)
    }

    fn calibrate(&mut self, frames: &[Frame], ctx: &CalibrationContext) -> Result<Value, String> {
        let rate = ctx.rate;
        let window = self.window_frames(rate);
        let step = (window / 4).max(1);
        if let Some(first) = frames.first() {
            if frames.iter().any(|f| f.amplitudes.len() != first.amplitudes.len()) {
                return Err("Detektor obecnosci wymaga ramek jednej dlugosci (filtr subcarrier_mask \
                            w lancuchu filtrow)"
                    .into());
            }
        }
        if frames.len() < window {
            return Err(format!(
                "Za malo pakietow do kalibracji ({}, potrzeba co najmniej {window}). Wydluz \
                 kalibracje lub zwieksz tempo nadawania.",
                frames.len()
            ));
        }
        let rows: Vec<&[f64]> = frames.iter().map(|f| f.amplitudes.as_slice()).collect();
        let profile = numeric::column_mean(&rows);
        let std: Vec<f64> = numeric::column_std(&rows).into_iter().map(|s| s.max(MIN_STD)).collect();

        // Rozklad cech w pustym pokoju -> progi
        let mut motions = Vec::new();
        let mut deviations = Vec::new();
        let mut i = 0;
        while i + window <= rows.len() {
            let (m, d) = compute_features(&rows[i..i + window], &profile, &std);
            motions.push(m);
            deviations.push(d);
            i += step;
        }
        let motion_threshold = numeric::percentile(&motions, self.percentile) * self.margin;
        let deviation_threshold = numeric::percentile(&deviations, self.percentile) * self.margin;
        if !motion_threshold.is_finite() || !deviation_threshold.is_finite() {
            return Err("Nie da sie wyznaczyc progow z danych kalibracji".into());
        }
        let calibration = PresenceCalibration {
            window,
            step,
            profile,
            std,
            motion_threshold: motion_threshold.max(MIN_THRESHOLD),
            deviation_threshold: deviation_threshold.max(MIN_THRESHOLD),
            packets_per_s: rate,
            n_frames: rows.len(),
        };
        let out = calibration.to_value();
        self.calibration = Some(calibration);
        self.state = State::Empty;
        self.reset_window();
        Ok(out)
    }

    fn calibration_failed(&mut self) {
        self.calibration = None;
        self.state = State::NoCalibration;
    }

    fn load_calibration(&mut self, data: &Value) -> Result<(), String> {
        self.calibration = Some(PresenceCalibration::from_value(data)?);
        self.state = State::Empty;
        self.reset_window();
        Ok(())
    }

    fn calibration_dict(&self) -> Value {
        self.calibration.as_ref().map_or_else(|| Value::Object(Map::new()), |k| k.to_value())
    }

    fn describe(&self) -> String {
        match &self.calibration {
            None => String::new(),
            Some(k) => format!(
                "{} pakietow, okno {} pakietow, progi: ruch {:.4}, odchylenie {:.3}",
                k.n_frames, k.window, k.motion_threshold, k.deviation_threshold
            ),
        }
    }

    fn process(&mut self, frame: &Frame) -> Vec<Event> {
        let Some((profile_len, window, step, packets_per_s)) = self
            .calibration
            .as_ref()
            .map(|k| (k.profile.len(), k.window, k.step, k.packets_per_s))
        else {
            return Vec::new();
        };
        if !frame.time.is_finite()
            || frame.amplitudes.iter().any(|a| !a.is_finite() || *a < 0.0)
            || frame.amplitudes.len() != profile_len
        {
            return Vec::new(); // ramka nie pasuje do kalibracji
        }

        if let Some(previous_time) = self.last_frame_time {
            if frame.time == previous_time {
                return Vec::new();
            }
            let gap_limit = if packets_per_s.is_finite() && packets_per_s > 0.0 {
                let duration = (window as f64 / packets_per_s) * 2.0;
                (duration.is_finite() && duration > 0.0).then_some(duration)
            } else {
                None
            };
            if frame.time < previous_time
                || gap_limit.is_some_and(|limit| frame.time - previous_time > limit)
            {
                // A stream gap or new timestamp epoch invalidates pending evidence, not state.
                self.reset_window();
            }
        }
        self.last_frame_time = Some(frame.time);

        self.window.push_back(frame.amplitudes.clone());
        if self.window.len() > window {
            self.window.pop_front();
        }
        if self.window.len() < window {
            return Vec::new();
        }
        // Cechy liczymy co `step` pakietow, nie przy kazdym
        self.since_eval += 1;
        if self.since_eval < step {
            return Vec::new();
        }
        self.since_eval = 0;

        let rows: Vec<&[f64]> = self.window.iter().map(|a| a.as_slice()).collect();
        let Some(k) = self.calibration.as_ref() else {
            return Vec::new();
        };
        let (motion, deviation) = compute_features(&rows, &k.profile, &k.std);
        self.motion_score = motion / k.motion_threshold;
        self.deviation_score = deviation / k.deviation_threshold;

        let raw = if self.motion_score > 1.0 {
            State::Motion
        } else if self.deviation_score > 1.0 {
            if self.state == State::Empty {
                let median = numeric::column_median(&rows);
                let median_deviation = numeric::mean(
                    &median
                        .iter()
                        .zip(k.profile.iter())
                        .zip(k.std.iter())
                        .map(|((m, p), s)| (m - p).abs() / s)
                        .collect::<Vec<_>>(),
                );
                if median_deviation > k.deviation_threshold {
                    State::Static
                } else {
                    State::Empty
                }
            } else {
                // Corroboration is only an entry gate; while occupied, keep the
                // established mean/MAD classification for subtype and exit timing.
                State::Static
            }
        } else {
            State::Empty
        };
        self.hysteresis(raw, frame.time).into_iter().collect()
    }

    fn snapshot(&self) -> DetectorSnapshot {
        DetectorSnapshot { state: self.state, motion_score: self.motion_score, deviation_score: self.deviation_score }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detector(state: State, confirmations: i64) -> PresenceDetector {
        let mut detector = PresenceDetector::new(1.0, 1.5, 99.0, confirmations);
        detector.state = state;
        detector
    }

    #[test]
    fn alternating_occupancy_candidates_confirm_presence() {
        let mut detector = detector(State::Empty, 3);

        assert!(detector.hysteresis(State::Motion, 1.0).is_none());
        assert!(detector.hysteresis(State::Static, 2.0).is_none());
        assert!(detector.hysteresis(State::Motion, 3.0).is_some());
        assert_eq!(detector.state, State::Motion);
    }

    #[test]
    fn empty_candidate_interrupts_occupancy_confirmation() {
        let mut detector = detector(State::Empty, 3);

        assert!(detector.hysteresis(State::Motion, 1.0).is_none());
        assert!(detector.hysteresis(State::Static, 2.0).is_none());
        assert!(detector.hysteresis(State::Empty, 3.0).is_none());
        assert!(detector.hysteresis(State::Motion, 4.0).is_none());
        assert!(detector.hysteresis(State::Static, 5.0).is_none());
        assert_eq!(detector.state, State::Empty);
    }

    #[test]
    fn subtype_and_exit_transitions_still_require_stable_candidates() {
        let mut detector = detector(State::Motion, 2);

        assert!(detector.hysteresis(State::Static, 1.0).is_none());
        assert!(detector.hysteresis(State::Motion, 2.0).is_none());
        assert!(detector.hysteresis(State::Static, 3.0).is_none());
        assert!(detector.hysteresis(State::Static, 4.0).is_some());
        assert_eq!(detector.state, State::Static);

        assert!(detector.hysteresis(State::Empty, 5.0).is_none());
        assert!(detector.hysteresis(State::Static, 6.0).is_none());
        assert!(detector.hysteresis(State::Empty, 7.0).is_none());
        assert!(detector.hysteresis(State::Empty, 8.0).is_some());
        assert_eq!(detector.state, State::Empty);
    }

    #[test]
    fn single_occupancy_transient_does_not_change_empty_state() {
        let mut detector = detector(State::Empty, 3);

        assert!(detector.hysteresis(State::Motion, 1.0).is_none());
        assert!(detector.hysteresis(State::Empty, 2.0).is_none());
        assert_eq!(detector.state, State::Empty);
        assert_eq!(detector.candidate_count, 0);
    }

    #[test]
    fn reset_window_clears_feature_scores() {
        let mut detector = detector(State::Empty, 3);
        detector.motion_score = 2.0;
        detector.deviation_score = 3.0;

        detector.reset_window();

        assert_eq!(detector.motion_score, 0.0);
        assert_eq!(detector.deviation_score, 0.0);
    }
}
