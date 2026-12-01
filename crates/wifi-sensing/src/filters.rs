//! Filtry: przetwarzanie wstepne ramek przed detektorami.
//!
//! Lancuch filtrow pochodzi z konfiguracji ([filters] chain). Kazdy filtr:
//! - `calibrate(frames, ctx)` uczy sie na ramkach z pustego pokoju (dostaje
//!   wynik poprzednich filtrow) i zwraca sekcje pliku kalibracji,
//! - `load_calibration(data)` wczytuje taka sekcje,
//! - `apply(frame)` zwraca przetworzona ramke albo None (ramka odrzucona).
//!
//! Filtry nie robia I/O i nie czytaja zegara.

use serde_json::{json, Map, Value};

use crate::model::{CalibrationContext, Frame};
use crate::numeric;

/// Najmniej aktywnych podnosnych, przy ktorych kalibracja ma sens
pub const MIN_ACTIVE_SUBCARRIERS: usize = 4;
/// Kazde pole LTF bufora CSI ESP32 to 64 podnosne (HT20).
pub const LTF_SUBCARRIERS: usize = 64;
/// Pierwsze 2 podnosne bufora sa na ESP32 nieprawidlowe (first_word_invalid).
pub const INVALID_FIRST_SUBCARRIERS: usize = 2;

/// Nazwy filtrow w rejestrze (klucze [filters] chain).
pub const FILTER_NAMES: [&str; 2] = ["subcarrier_mask", "agc_normalization"];

/// Interfejs filtra.
pub trait Filter: Send {
    fn name(&self) -> &'static str;
    /// Parametry z konfiguracji (zapisywane w nagraniu i wynikach).
    fn params(&self) -> Map<String, Value> {
        Map::new()
    }
    fn calibrated(&self) -> bool {
        true
    }
    /// Zapomina kalibracje (przed nowa kalibracja albo po bledzie).
    fn reset(&mut self) {}
    /// Uczy sie na ramkach z pustego pokoju; Err = z tych danych nie da sie skalibrowac.
    fn calibrate(&mut self, _frames: &[Frame], _ctx: &CalibrationContext) -> Result<Value, String> {
        Ok(Value::Object(Map::new()))
    }
    /// Wczytuje sekcje zwrocona wczesniej przez calibrate() (brak sekcji = pusty obiekt).
    fn load_calibration(&mut self, _data: &Value) -> Result<(), String> {
        Ok(())
    }
    fn calibration_dict(&self) -> Value {
        Value::Object(Map::new())
    }
    /// Krotki opis kalibracji do konsoli (pusty = nic do pokazania).
    fn describe(&self) -> String {
        String::new()
    }
    fn apply(&mut self, frame: &Frame) -> Option<Frame>;
}

/// Liczba aktywnych podnosnych w kazdym polu LTF (bez pustych pol);
/// pusty wektor = jeden blok (ramka ma jedno pole albo dlugosc nie jest wielokrotnoscia 64).
pub fn block_sizes(mask: &[bool]) -> Vec<usize> {
    let n = mask.len();
    if n <= LTF_SUBCARRIERS || !n.is_multiple_of(LTF_SUBCARRIERS) {
        return Vec::new();
    }
    let sizes: Vec<usize> = mask
        .chunks(LTF_SUBCARRIERS)
        .map(|c| c.iter().filter(|&&m| m).count())
        .filter(|&s| s > 0)
        .collect();
    if sizes.len() > 1 {
        sizes
    } else {
        Vec::new()
    }
}

/// Dzieli amplitudy kazdego bloku przez srednia tego bloku; None, gdy ktoras srednia <= 0.
///
/// ESP32 ma automatyczna regulacje wzmocnienia (AGC), a pola LTF w jednym
/// pakiecie maja rozne, skaczace skale. Po normalizacji porownujemy ksztalt
/// profilu amplitud w kazdym polu, a nie jego bezwzgledna skale.
/// `blocks` pusty albo nie sumujacy sie do dlugosci pakietu = jeden blok.
pub fn normalize(amplitudes: &[f64], blocks: &[usize]) -> Option<Vec<f64>> {
    if amplitudes.is_empty() {
        return None;
    }
    let whole = [amplitudes.len()];
    let sizes: &[usize] = if !blocks.is_empty() && blocks.iter().sum::<usize>() == amplitudes.len() {
        blocks
    } else {
        &whole
    };
    let mut out = Vec::with_capacity(amplitudes.len());
    let mut start = 0;
    for &n in sizes {
        let segment = &amplitudes[start..start + n];
        let mean = numeric::mean(segment);
        if mean.is_nan() || mean <= 0.0 {
            return None;
        }
        out.extend(segment.iter().map(|x| x / mean));
        start += n;
    }
    Some(out)
}

fn param_f64(name: &str, key: &str, v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| format!("{name}.{key}: oczekiwano liczby")),
        Value::String(s) => s.trim().parse().map_err(|_| format!("{name}.{key}: oczekiwano liczby, jest {s:?}")),
        _ => Err(format!("{name}.{key}: oczekiwano liczby, jest {v}")),
    }
}

/// Wybiera ramki o dominujacej dlugosci i aktywne podnosne.
///
/// W kalibracji bierzemy najczestsza dlugosc, a aktywne sa podnosne niezerowe
/// w zdecydowanej wiekszosci pakietow. Dwie pierwsze podnosne bufora sa zawsze
/// pomijane. Ramki o innej dlugosci sa potem odrzucane. Ramka po masce niesie
/// `blocks`: ile aktywnych podnosnych przypada na kazde pole LTF.
#[derive(Clone, Debug)]
pub struct SubcarrierMask {
    pub active_fraction: f64,
    pub length: Option<usize>,
    pub mask: Option<Vec<bool>>,
    pub blocks: Vec<usize>,
    /// ramki odrzucone przez inna dlugosc
    pub rejected: u64,
}

impl SubcarrierMask {
    pub fn new(active_fraction: f64) -> SubcarrierMask {
        SubcarrierMask { active_fraction, length: None, mask: None, blocks: Vec::new(), rejected: 0 }
    }

    fn active_count(&self) -> usize {
        self.mask.as_ref().map_or(0, |m| m.iter().filter(|&&x| x).count())
    }
}

impl Default for SubcarrierMask {
    fn default() -> SubcarrierMask {
        SubcarrierMask::new(0.9)
    }
}

impl Filter for SubcarrierMask {
    fn name(&self) -> &'static str {
        "subcarrier_mask"
    }

    fn params(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("active_fraction".into(), json!(self.active_fraction));
        m
    }

    fn calibrated(&self) -> bool {
        self.mask.is_some()
    }

    fn reset(&mut self) {
        self.length = None;
        self.mask = None;
        self.blocks.clear();
        self.rejected = 0;
    }

    fn calibrate(&mut self, frames: &[Frame], ctx: &CalibrationContext) -> Result<Value, String> {
        if frames.is_empty() {
            return Err("Brak pakietow w czasie kalibracji".into());
        }
        // Najczestsza dlugosc (przy remisie pierwsza napotkana, jak Counter.most_common)
        let mut counts: Vec<(usize, usize)> = Vec::new();
        for f in frames {
            let len = f.amplitudes.len();
            match counts.iter_mut().find(|(l, _)| *l == len) {
                Some(c) => c.1 += 1,
                None => counts.push((len, 1)),
            }
        }
        let mut length = counts[0].0;
        let mut best = counts[0].1;
        for &(l, c) in &counts[1..] {
            if c > best {
                best = c;
                length = l;
            }
        }
        let rows: Vec<&[f64]> =
            frames.iter().filter(|f| f.amplitudes.len() == length).map(|f| f.amplitudes.as_slice()).collect();
        if rows.len() < ctx.min_frames {
            return Err(format!(
                "Za malo pakietow do kalibracji ({}, potrzeba co najmniej {}). Wydluz kalibracje \
                 lub zwieksz tempo nadawania.",
                rows.len(),
                ctx.min_frames
            ));
        }
        let n = rows.len() as f64;
        let mut mask: Vec<bool> = (0..length)
            .map(|j| {
                let active = rows.iter().filter(|r| r[j] > 0.0).count() as f64;
                active / n > self.active_fraction
            })
            .collect();
        for m in mask.iter_mut().take(INVALID_FIRST_SUBCARRIERS) {
            *m = false;
        }
        if mask.iter().filter(|&&m| m).count() < MIN_ACTIVE_SUBCARRIERS {
            return Err("Za malo aktywnych podnosnych w danych".into());
        }
        self.length = Some(length);
        self.blocks = block_sizes(&mask);
        self.mask = Some(mask);
        self.rejected = 0;
        Ok(self.calibration_dict())
    }

    fn load_calibration(&mut self, data: &Value) -> Result<(), String> {
        let missing = |k: &str| format!("w kalibracji brakuje klucza '{k}'");
        let length = data.get("length").ok_or_else(|| missing("length"))?;
        let length = length
            .as_f64()
            .filter(|l| *l >= 0.0)
            .map(|l| l as usize)
            .ok_or_else(|| format!("zla dlugosc ramki w kalibracji: {length}"))?;
        let mask = data.get("mask").ok_or_else(|| missing("mask"))?;
        let mask: Vec<bool> = mask
            .as_array()
            .ok_or_else(|| "maska w kalibracji musi byc lista".to_string())?
            .iter()
            .map(|v| match v {
                Value::Bool(b) => *b,
                Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
                _ => false,
            })
            .collect();
        if mask.len() != length {
            return Err(format!("maska ma {} pozycji, a dlugosc ramki to {length}", mask.len()));
        }
        self.length = Some(length);
        self.blocks = block_sizes(&mask);
        self.mask = Some(mask);
        self.rejected = 0;
        Ok(())
    }

    fn calibration_dict(&self) -> Value {
        match (&self.mask, self.length) {
            (Some(mask), Some(length)) => {
                let m: Vec<i64> = mask.iter().map(|&b| i64::from(b)).collect();
                json!({"length": length, "mask": m})
            }
            _ => Value::Object(Map::new()),
        }
    }

    fn describe(&self) -> String {
        let Some(length) = self.length else {
            return String::new();
        };
        if self.mask.is_none() {
            return String::new();
        }
        let mut text = format!("{} aktywnych podnosnych (dlugosc ramki {length})", self.active_count());
        if !self.blocks.is_empty() {
            let parts: Vec<String> = self.blocks.iter().map(|n| n.to_string()).collect();
            text += &format!(", pola LTF: {}", parts.join(" + "));
        }
        text
    }

    fn apply(&mut self, frame: &Frame) -> Option<Frame> {
        let (Some(length), Some(mask)) = (self.length, self.mask.as_ref()) else {
            self.rejected += 1;
            return None;
        };
        if frame.amplitudes.len() != length {
            self.rejected += 1;
            return None;
        }
        let selected: Vec<f64> =
            frame.amplitudes.iter().zip(mask.iter()).filter(|(_, &m)| m).map(|(a, _)| *a).collect();
        Some(frame.with_amplitudes(selected, Some(self.blocks.clone())))
    }
}

/// Normalizacja AGC: amplitudy kazdego pola LTF / ich srednia (bez kalibracji).
#[derive(Clone, Debug, Default)]
pub struct AgcNormalization;

impl Filter for AgcNormalization {
    fn name(&self) -> &'static str {
        "agc_normalization"
    }

    fn apply(&mut self, frame: &Frame) -> Option<Frame> {
        let normalized = normalize(&frame.amplitudes, &frame.blocks)?;
        Some(frame.with_amplitudes(normalized, None))
    }
}

/// Filtr z rejestru; Err dla nieznanej nazwy albo zlych parametrow.
pub fn build_filter(name: &str, params: &Map<String, Value>) -> Result<Box<dyn Filter>, String> {
    match name {
        "subcarrier_mask" => {
            let mut f = SubcarrierMask::default();
            for (k, v) in params {
                match k.as_str() {
                    "active_fraction" => f.active_fraction = param_f64(name, k, v)?,
                    _ => return Err(format!("{name}: nieznany parametr {k:?}")),
                }
            }
            Ok(Box::new(f))
        }
        "agc_normalization" => {
            if let Some(k) = params.keys().next() {
                return Err(format!("{name}: nieznany parametr {k:?}"));
            }
            Ok(Box::new(AgcNormalization))
        }
        _ => {
            let mut names = FILTER_NAMES.to_vec();
            names.sort();
            Err(format!("nieznany filtr '{name}' (dostepne: {})", names.join(", ")))
        }
    }
}
