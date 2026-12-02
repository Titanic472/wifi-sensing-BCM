//! Latarka telefonu z Androidem (zamiennik phone_torch.py).
//!
//! Telefon otwiera w Chrome strone `torch.html` serwowana stad, a strona
//! wlacza i gasi latarke, gdy zmienia sie stan tutaj. Zmiany ida do strony
//! przez Server-Sent Events.
//!
//! Typowe podlaczenie przez USB (bez Wi-Fi; localhost pozwala Chrome uzyc
//! aparatu bez HTTPS):
//!
//! ```text
//! adb reverse tcp:8765 tcp:8765
//! wifi-sensing torch
//! # na telefonie: http://localhost:8765 w Chrome i Start
//! ```

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::Router;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use wifi_sensing::Log;

use crate::torch_sync::TorchControl;

pub const KEEPALIVE: Duration = Duration::from_secs(15);

/// Strona latarki wkompilowana w program (gdy brak pliku na dysku).
const EMBEDDED_PAGE: &str = include_str!("../../../torch.html");

/// Strona latarki: w trybie debug czytana z dysku przy kazdym zadaniu (zmiany bez
/// przebudowy), w release wkompilowana.
fn page() -> Option<String> {
    if cfg!(debug_assertions) {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../torch.html");
        if let Ok(text) = std::fs::read_to_string(path) {
            return Some(text);
        }
    }
    Some(EMBEDDED_PAGE.to_string())
}

#[derive(Default)]
struct Shared {
    anybody_here: bool,
    clients: Vec<(u64, mpsc::UnboundedSender<bool>)>,
    next_id: u64,
}

struct ServerParts {
    runtime: Runtime,
    shutdown: watch::Sender<bool>,
    addr: SocketAddr,
}

struct Inner {
    shared: Mutex<Shared>,
    log: Log,
    server: Mutex<Option<ServerParts>>,
}

/// Stan latarki plus maly serwer HTTP/SSE, ktorego slucha strona telefonu.
/// Klonowanie daje uchwyt do tej samej latarki.
#[derive(Clone)]
pub struct PhoneTorch {
    inner: Arc<Inner>,
}

impl PhoneTorch {
    /// Latarka bez serwera (tylko kolejki klientow; testy).
    pub fn new(log: Log) -> PhoneTorch {
        PhoneTorch {
            inner: Arc::new(Inner { shared: Mutex::new(Shared::default()), log, server: Mutex::new(None) }),
        }
    }

    /// Latarka z serwerem w tle na host:port (0.0.0.0 = wszystkie interfejsy).
    pub fn start(host: &str, port: u16, log: Log) -> io::Result<PhoneTorch> {
        let torch = PhoneTorch::new(log);
        torch.serve(host, port)?;
        Ok(torch)
    }

    /// Uruchamia serwer tej latarki (wlasny runtime tokio w tle).
    pub fn serve(&self, host: &str, port: u16) -> io::Result<SocketAddr> {
        let listener = std::net::TcpListener::bind((host, port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("phone-torch")
            .enable_all()
            .build()?;
        let (shutdown, mut stop) = watch::channel(false);
        {
            let _enter = runtime.enter();
            let listener = crate::server::nodelay(tokio::net::TcpListener::from_std(listener)?);
            let app = Router::new().fallback(dispatch).with_state(self.clone());
            runtime.spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = stop.wait_for(|v| *v).await;
                    })
                    .await;
            });
        }
        let old = self.inner.server.lock().unwrap().replace(ServerParts { runtime, shutdown, addr });
        if let Some(old) = old {
            let _ = old.shutdown.send(true);
            old.runtime.shutdown_background();
        }
        Ok(addr)
    }

    /// Adres serwera (None bez serwera).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.server.lock().unwrap().as_ref().map(|s| s.addr)
    }

    /// true = ktos wykryty = latarka ON.
    pub fn anybody_here(&self) -> bool {
        self.inner.shared.lock().unwrap().anybody_here
    }

    /// Ustawia stan; bez zmiany nic nie wysyla.
    pub fn set_anybody_here(&self, value: bool) {
        let mut shared = self.inner.shared.lock().unwrap();
        if shared.anybody_here == value {
            return;
        }
        shared.anybody_here = value;
        shared.clients.retain(|(_, tx)| tx.send(value).is_ok());
    }

    pub fn toggle(&self) {
        let mut shared = self.inner.shared.lock().unwrap();
        let value = !shared.anybody_here;
        shared.anybody_here = value;
        shared.clients.retain(|(_, tx)| tx.send(value).is_ok());
    }

    pub fn client_count(&self) -> usize {
        self.inner.shared.lock().unwrap().clients.len()
    }

    /// Nowy klient: kolejka z biezacym stanem na poczatku.
    pub fn subscribe(&self) -> (u64, mpsc::UnboundedReceiver<bool>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut shared = self.inner.shared.lock().unwrap();
        let _ = tx.send(shared.anybody_here);
        shared.next_id += 1;
        let id = shared.next_id;
        shared.clients.push((id, tx));
        (id, rx)
    }

    pub fn unsubscribe(&self, id: u64) {
        self.inner.shared.lock().unwrap().clients.retain(|(i, _)| *i != id);
    }

    /// Zatrzymuje serwer (strony telefonow traca polaczenie).
    pub fn stop(&self) {
        let parts = self.inner.server.lock().unwrap().take();
        if let Some(parts) = parts {
            let _ = parts.shutdown.send(true);
            self.inner.shared.lock().unwrap().clients.clear();
            parts.runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl TorchControl for PhoneTorch {
    fn anybody_here(&self) -> bool {
        PhoneTorch::anybody_here(self)
    }
    fn set_anybody_here(&self, value: bool) {
        PhoneTorch::set_anybody_here(self, value)
    }
}

fn send(status: StatusCode, content_type: &'static str, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn dispatch(State(torch): State<PhoneTorch>, request: Request) -> Response {
    if request.method() != Method::GET {
        return send(StatusCode::NOT_IMPLEMENTED, "text/plain", b"Unsupported method".to_vec());
    }
    match request.uri().path() {
        "/" | "/index.html" => match page() {
            Some(body) => send(StatusCode::OK, "text/html; charset=utf-8", body.into_bytes()),
            None => send(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", b"torch.html missing".to_vec()),
        },
        "/events" => serve_events(torch),
        "/state" => {
            let body = format!("{{\"anybody_here\": {}}}", torch.anybody_here());
            send(StatusCode::OK, "application/json", body.into_bytes())
        }
        _ => send(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec()),
    }
}

/// Wyrejestrowuje telefon po rozlaczeniu.
struct PhoneGuard {
    torch: PhoneTorch,
    id: u64,
}

impl Drop for PhoneGuard {
    fn drop(&mut self) {
        self.torch.unsubscribe(self.id);
        (self.torch.inner.log)(&format!(
            "[torch] phone disconnected ({} client(s))",
            self.torch.client_count()
        ));
    }
}

fn serve_events(torch: PhoneTorch) -> Response {
    let (id, rx) = torch.subscribe();
    (torch.inner.log)(&format!("[torch] phone connected ({} client(s))", torch.client_count()));
    let guard = PhoneGuard { torch, id };
    let stream = futures_util::stream::unfold((guard, rx), |(guard, mut rx)| async move {
        let message = match tokio::time::timeout(KEEPALIVE, rx.recv()).await {
            Ok(Some(value)) => format!("data: {}\n\n", if value { "on" } else { "off" }),
            Ok(None) => return None,
            Err(_) => ": keepalive\n\n".to_string(),
        };
        Some((Ok::<String, Infallible>(message), (guard, rx)))
    });
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
