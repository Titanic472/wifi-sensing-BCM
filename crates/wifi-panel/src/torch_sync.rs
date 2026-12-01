//! Latarka telefonu sterowana stanem detektora obecnosci.
//!
//! - obecnosc (ruch albo bez ruchu) -> latarka ON od razu,
//! - kazdy inny stan (pusto, kalibracja, brak kalibracji) -> latarka gasnie, gdy
//!   od ostatniej obecnosci minie `off_delay_s` sekund i nikt sie nie pojawi.
//!
//! Czas to czas ramki z backendu (`Observation::time`), jak w calym panelu,
//! wiec w symulatorze z `--speed` skaluje sie razem z reszta.

use std::sync::Arc;

use wifi_sensing::model::{Observation, State, PRESENCE};
use wifi_sensing::Log;

use crate::util::fmt_g;

pub const OFF_DELAY_S: f64 = 10.0;

/// Cos, co ma stan "ktos jest" (PhoneTorch; w testach atrapa).
pub trait TorchControl: Send + Sync {
    fn anybody_here(&self) -> bool;
    fn set_anybody_here(&self, value: bool);
}

/// Obserwator potoku: `pipeline.add_observer(Box::new(move |obs| sync.observe(obs)))`.
/// Wolany z watku przetwarzania, wiec robi tylko O(1).
pub struct TorchSync {
    torch: Arc<dyn TorchControl>,
    detector: String,
    off_delay_s: f64,
    log: Log,
    /// czas ostatniej ramki ze stanem obecnosci
    last_seen: Option<f64>,
}

impl TorchSync {
    pub fn new(torch: Arc<dyn TorchControl>, off_delay_s: f64, log: Log) -> TorchSync {
        TorchSync { torch, detector: PRESENCE.to_string(), off_delay_s, log, last_seen: None }
    }

    /// Stan detektora w chwili t -> wlacza albo gasi latarke. Zwraca, czy ma swiecic.
    pub fn update(&mut self, state: Option<State>, t: f64) -> bool {
        let wanted = if state.is_some_and(State::is_presence) {
            self.last_seen = Some(t);
            true
        } else {
            self.last_seen.is_some_and(|seen| t - seen < self.off_delay_s)
        };
        if wanted != self.torch.anybody_here() {
            self.torch.set_anybody_here(wanted);
            if wanted {
                (self.log)("[LATARKA] Wlaczona: wykryto obecnosc");
            } else {
                (self.log)(&format!("[LATARKA] Zgaszona: {} s bez obecnosci", fmt_g(self.off_delay_s)));
            }
        }
        wanted
    }

    pub fn observe(&mut self, obs: &Observation) {
        let state = obs.detectors.get(&self.detector).map(|s| s.state);
        self.update(state, obs.time());
    }
}
