//! Wi-Fi Sensing: wykrywanie obecnosci na podstawie CSI z odbiornika ESP32.
//!
//! Ten sam kod dziala na zywo (port szeregowy), na nagraniach i na symulatorze.
//! Zasady (docs/ARCHITEKTURA.md): jedna sciezka danych, czas tylko z ramki,
//! logika nie robi I/O (zwraca zdarzenia), jeden watek przetwarzania.

pub mod app;
pub mod config;
pub mod detectors;
pub mod events;
pub mod filters;
pub mod formats;
pub mod model;
pub mod numeric;
pub mod pipeline;
pub mod simulator;
pub mod sources;

/// Wersja programu (zapisywana w metadanych nagran).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Funkcja wypisujaca komunikaty (konsola; w testach mozna zbierac do wektora).
pub type Log = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

/// Komunikaty na standardowe wyjscie.
pub fn stdout_log() -> Log {
    std::sync::Arc::new(|msg: &str| println!("{msg}"))
}

/// Komunikaty wyrzucane (testy).
pub fn null_log() -> Log {
    std::sync::Arc::new(|_: &str| {})
}
