//! Syntetyczny generator CSI (demo bez sprzetu i testy).
//!
//! Model sygnalu jak w wersji Python (wifi_sensing/simulator.py): 64 podnosne =
//! 128 wartosci int8 (pary im, re), podnosne ochronne i DC zerowe; pusty pokoj =
//! staly profil + szum; ruch = profil modulowany sinusoida 1.3 Hz z innym
//! przesunieciem fazy na kazdej podnosnej; bez ruchu = inny staly profil; AGC =
//! losowe wzmocnienie 0.85-1.15 calego pakietu; losowa faza.
//!
//! Czas jest WIRTUALNY: pakiet numer n ma czas n / packets_per_s, wiec ten sam
//! seed daje te same dane niezaleznie od tempa pobierania. Generator liczb
//! losowych jest inny niz numpy, wiec dane NIE sa identyczne z wersja Python
//! (nagrania wzorcowe w tests/data sa zapisanymi plikami, wiec to nie szkodzi).

use std::collections::VecDeque;
use std::f64::consts::PI;

use rand::{Rng, SeedableRng};
use rand_distr::{Distribution, Normal, StandardNormal};
use rand_pcg::Pcg64;

pub const EMPTY: &str = "PUSTO";
pub const MOTION: &str = "OBECNOSC_RUCH";
pub const STATIC: &str = "OBECNOSC_BEZ_RUCHU";

/// Skroty stanow do podawania scenariusza w linii polecen.
pub fn state_alias(key: &str) -> Option<&'static str> {
    Some(match key {
        "pusto" | "0" => EMPTY,
        "ruch" | "1" | "obecnosc_ruch" => MOTION,
        "bez_ruchu" | "2" | "obecnosc_bez_ruchu" => STATIC,
        _ => return None,
    })
}

const NOISE: f64 = 0.4;
const MOTION_DEPTH: f64 = 0.15;
const MOTION_HZ: f64 = 1.3;
const STATIC_CHANGE: f64 = 0.15;
const AGC_RANGE: (f64, f64) = (0.85, 1.15);
const N_SUBCARRIERS: usize = 64;

/// Posortowany scenariusz (jak Python sorted() na krotkach).
fn sorted_scenario(scenario: &[(f64, String)]) -> Vec<(f64, String)> {
    let mut s = scenario.to_vec();
    s.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    s
}

/// Generator wartosci CSI dla scenariusza [(start_s, stan), ...].
pub struct SyntheticCsi {
    scenario: Vec<(f64, String)>,
    packets_per_s: f64,
    active: Vec<bool>,
    empty_profile: Vec<f64>,
    static_profile: Vec<f64>,
    rng: Pcg64,
}

impl SyntheticCsi {
    pub fn new(scenario: &[(f64, String)], seed: u64, packets_per_s: f64) -> Result<SyntheticCsi, String> {
        if scenario.is_empty() {
            return Err("scenariusz nie moze byc pusty".into());
        }
        if packets_per_s.is_nan() || packets_per_s <= 0.0 {
            return Err("packets_per_s musi byc > 0".into());
        }
        let n = N_SUBCARRIERS;
        let mut rng = Pcg64::seed_from_u64(seed);
        // Podnosne ochronne (poczatek, koniec) i DC (srodek) sa zerowe.
        let mut active = vec![true; n];
        for i in (0..6).chain([n / 2]).chain(n - 5..n) {
            active[i] = false;
        }
        let mut empty_profile: Vec<f64> = (0..n).map(|_| 15.0 + 20.0 * rng.gen::<f64>()).collect();
        let mut static_profile: Vec<f64> = empty_profile
            .iter()
            .map(|p| {
                let z: f64 = StandardNormal.sample(&mut rng);
                p * (1.0 + STATIC_CHANGE * z)
            })
            .collect();
        for i in 0..n {
            if !active[i] {
                empty_profile[i] = 0.0;
                static_profile[i] = 0.0;
            }
        }
        Ok(SyntheticCsi {
            scenario: sorted_scenario(scenario),
            packets_per_s,
            active,
            empty_profile,
            static_profile,
            // Osobny generator na szum pakietow: kolejnosc wywolan = numer pakietu.
            rng: Pcg64::seed_from_u64(seed.wrapping_add(1)),
        })
    }

    pub fn packets_per_s(&self) -> f64 {
        self.packets_per_s
    }

    /// Prawdziwy stan pomieszczenia w chwili t (s od poczatku).
    pub fn state_at(&self, t: f64) -> &str {
        let i = self.scenario.partition_point(|(start, _)| *start <= t);
        &self.scenario[i.saturating_sub(1)].1
    }

    /// Amplitudy dla chwili t (zuzywa szum z generatora).
    pub fn amplitudes(&mut self, t: f64) -> Vec<f64> {
        let state = self.state_at(t).to_string();
        let profile = if state == STATIC { &self.static_profile } else { &self.empty_profile };
        let depth = if state == MOTION { MOTION_DEPTH } else { 0.0 };
        let noise = Normal::new(0.0, NOISE).expect("odchylenie > 0");
        let mut a: Vec<f64> = profile
            .iter()
            .enumerate()
            .map(|(i, p)| p * (1.0 + depth * (2.0 * PI * MOTION_HZ * t + i as f64).sin()))
            .collect();
        for x in a.iter_mut() {
            *x += noise.sample(&mut self.rng);
        }
        let gain = self.rng.gen_range(AGC_RANGE.0..AGC_RANGE.1);
        for (x, active) in a.iter_mut().zip(self.active.iter()) {
            *x = if *active { x.max(0.0) * gain } else { 0.0 };
        }
        a
    }

    /// 128 wartosci int8 (im, re, ...) dla chwili t.
    pub fn values(&mut self, t: f64) -> Vec<i64> {
        let a = self.amplitudes(t);
        let mut vals = Vec::with_capacity(2 * a.len());
        for amp in a {
            let phase = self.rng.gen_range(0.0..2.0 * PI);
            let im = (amp * phase.sin()).round_ties_even().clamp(-128.0, 127.0) as i64;
            let re = (amp * phase.cos()).round_ties_even().clamp(-128.0, 127.0) as i64;
            vals.push(im);
            vals.push(re);
        }
        vals
    }

    /// Linia "CSI,<ms ESP32>,v1,..." dla pakietu numer n (od 0).
    pub fn packet_line(&mut self, n: u64) -> String {
        let t = n as f64 / self.packets_per_s;
        let values = self.values(t);
        format_csi_line((t * 1000.0).round_ties_even() as i64, &values)
    }
}

pub fn format_csi_line(esp_ms: i64, values: &[i64]) -> String {
    let mut line = format!("CSI,{esp_ms},");
    let parts: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    line.push_str(&parts.join(","));
    line
}

/// Uszkodzone linie CSI wstawiane po pakiecie numer k (od 1).
const CORRUPTED: [(u64, &str); 4] = [
    (37, "CSI,3700,4,-5,1"),        // urwana w pol pary (nieparzysta liczba wartosci)
    (211, "CSI,21100,abc,2,3,4"),   // nie-liczba
    (400, "CSI,40000"),             // za krotka
    (733, "CSI,73300,1,2,3,x9,5,6"), // smiec w srodku
];

/// Strumien surowych linii jak z portu szeregowego odbiornika; extras=true wstawia
/// deterministycznie: ucieta pierwsza linie, RSSI co 25 pakietow, log STAT co 100,
/// pakiet 384 wartosci co 97, kilka uszkodzonych linii CSI (jak w Pythonie).
pub struct SyntheticLineStream {
    generator: SyntheticCsi,
    extras: bool,
    n: u64,
    queue: VecDeque<String>,
    rng: Pcg64,
}

impl SyntheticLineStream {
    pub fn new(generator: SyntheticCsi, extras: bool, seed: u64) -> SyntheticLineStream {
        let mut queue = VecDeque::new();
        if extras {
            queue.push_back("12,-4,7,3".to_string()); // ucieta pierwsza linia
        }
        SyntheticLineStream { generator, extras, n: 0, queue, rng: Pcg64::seed_from_u64(seed.wrapping_add(1000)) }
    }

    /// Numer nastepnego pakietu CSI (= liczba juz wygenerowanych).
    pub fn packet_index(&self) -> u64 {
        self.n
    }

    /// Czy w kolejce czekaja dodatkowe linie.
    pub fn has_queued(&self) -> bool {
        !self.queue.is_empty()
    }

    pub fn packets_per_s(&self) -> f64 {
        self.generator.packets_per_s()
    }

    pub fn generator(&self) -> &SyntheticCsi {
        &self.generator
    }

    /// Nastepna linia (bez znaku konca linii).
    pub fn next_line(&mut self) -> String {
        if let Some(line) = self.queue.pop_front() {
            return line;
        }
        let n = self.n;
        self.n += 1;
        let main = self.generator.packet_line(n);
        if self.extras {
            let k = n + 1;
            let ms = (n as f64 / self.generator.packets_per_s() * 1000.0).round_ties_even() as i64;
            if k.is_multiple_of(25) {
                let rssi = -45 + self.rng.gen_range(-3..4);
                self.queue.push_back(format!("RSSI,{ms},{rssi}"));
            }
            if k.is_multiple_of(100) {
                self.queue.push_back(format!("[CSI_RECEIVER] STAT: CSI razem={k}, od nadajnika={k}"));
            }
            if k.is_multiple_of(97) {
                let long: Vec<i64> = (0..384).map(|_| self.rng.gen_range(-40..41)).collect();
                self.queue.push_back(format_csi_line(ms, &long));
            }
            if let Some((_, line)) = CORRUPTED.iter().find(|(c, _)| *c == k) {
                self.queue.push_back(line.to_string());
            }
        }
        main
    }

    /// (czas_wirtualny_s, linia)
    pub fn next_timed_line(&mut self) -> (f64, String) {
        let t = self.n as f64 / self.generator.packets_per_s();
        (t, self.next_line())
    }

    /// Wszystkie linie do `duration_s` czasu wirtualnego, bez opoznien (testy).
    pub fn lines_until(&mut self, duration_s: f64) -> Vec<(f64, String)> {
        let total = (duration_s * self.packets_per_s()) as u64;
        let mut out = Vec::new();
        while self.n < total || !self.queue.is_empty() {
            out.push(self.next_timed_line());
        }
        out
    }
}

/// "0:pusto,45:ruch,60:bez_ruchu" -> [(0.0, "PUSTO"), (45.0, "OBECNOSC_RUCH"), ...]
/// (stan pelna nazwa, skrot pusto/ruch/bez_ruchu albo cyfra 0/1/2), posortowane.
pub fn parse_scenario(text: &str) -> Result<Vec<(f64, String)>, String> {
    let mut scenario = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((start, state)) = part.split_once(':') else {
            return Err(format!("zly fragment scenariusza '{part}' (oczekiwano CZAS:STAN)"));
        };
        let key = state.trim().to_lowercase();
        let state_name = state_alias(&key).ok_or_else(|| format!("nieznany stan '{state}' w scenariuszu"))?;
        let start: f64 = start
            .trim()
            .parse()
            .map_err(|_| format!("could not convert string to float: '{start}'"))?;
        scenario.push((start, state_name.to_string()));
    }
    if scenario.is_empty() {
        return Err("scenariusz nie moze byc pusty".into());
    }
    Ok(sorted_scenario(&scenario))
}
