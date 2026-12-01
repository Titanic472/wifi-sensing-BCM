//! Panel webowy (styl liquid glass) i latarka telefonu dla wifi-sensing.
//!
//! Zamiennik pakietu Python `frontend/` i `phone_torch.py`. Protokol HTTP/SSE
//! jest taki sam jak w wersji Python, wiec strona w `frontend/static/` i
//! `torch.html` dzialaja bez zmian:
//!
//! - panel (domyslnie 127.0.0.1:8080): `GET /`, `GET /static/...`, `GET /stream`
//!   (SSE: najpierw "init", potem przyrosty "tick"), `POST /api/key`,
//! - latarka (domyslnie port 8765): `GET /`, `GET /events` (SSE "on"/"off"),
//!   `GET /state`.
//!
//! Backend jest uzywany jako biblioteka: obserwator ramek i odbiorca szyny
//! zdarzen (`bridge::Bridge`), migawka i komendy przez `PipelineHandle`.

pub mod bridge;
mod run;
pub mod server;
pub mod torch;
pub mod torch_sync;
mod util;

pub use run::{run_panel, PanelOptions};

/// Domyslny port strony latarki telefonu.
pub const TORCH_PORT: u16 = 8765;
/// Domyslny port panelu.
pub const HTTP_PORT: u16 = 8080;
/// Domyslny adres panelu (tylko ten komputer).
pub const HTTP_HOST: &str = "127.0.0.1";
