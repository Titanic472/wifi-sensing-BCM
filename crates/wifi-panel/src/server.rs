//! Serwer panelu: pliki statyczne, strumien SSE i komendy.
//!
//! ```text
//! GET  /            -> frontend/static/index.html
//! GET  /static/...  -> pliki frontendu
//! GET  /stream      -> Server-Sent Events: najpierw "init", potem przyrosty "tick"
//! POST /api/key     -> {"key": "k" | "0" | "1" | "2"}, jak klawisze w starym oknie wykresow
//! ```

use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::serve::{ListenerExt, TapIo};
use axum::Router;
use rust_embed::RustEmbed;
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use tokio::sync::{watch, Notify};
use wifi_sensing::model::{handle_key, CommandSink};

use crate::bridge::Bridge;
use crate::util::{display_url, origin_netloc, py_json_object, safe_relative};

/// Pliki frontendu: w trybie debug czytane z dysku (zmiany bez przebudowy),
/// w release wkompilowane w program.
#[derive(RustEmbed)]
#[folder = "../../frontend/static/"]
struct StaticFiles;

pub const ALLOWED_KEYS: [&str; 4] = ["k", "0", "1", "2"];
pub const KEEPALIVE: Duration = Duration::from_secs(15);
pub const CLIENT_QUEUE: usize = 64;
pub const MAX_BODY: usize = 1024;
pub const RATE_HZ: f64 = 15.0;

/// Typ MIME po rozszerzeniu (jak CONTENT_TYPES w server.py).
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "ico" => "image/x-icon",
        "png" => "image/png",
        _ => "application/octet-stream",
    }
}

/// Wiadomosc -> JSON (zwarte separatory, bez escapowania polskich znakow).
pub fn encode(message: &Value) -> String {
    serde_json::to_string(message).unwrap_or_else(|_| "{}".to_string())
}

// ------------------------------------------------------------------ Hub

/// Kolejka wiadomosci jednego klienta SSE (ograniczona przez Hub).
pub struct ClientQueue {
    items: Mutex<VecDeque<Arc<str>>>,
    notify: Notify,
    closed: AtomicBool,
}

impl ClientQueue {
    fn new() -> ClientQueue {
        ClientQueue { items: Mutex::new(VecDeque::new()), notify: Notify::new(), closed: AtomicBool::new(false) }
    }

    fn push(&self, data: Arc<str>) {
        self.items.lock().unwrap().push_back(data);
        self.notify.notify_one();
    }

    pub fn try_pop(&self) -> Option<Arc<str>> {
        self.items.lock().unwrap().pop_front()
    }

    pub fn len(&self) -> usize {
        self.items.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

/// Jeden nadawca: co 1/RATE_HZ s pyta most o przyrost, koduje JSON raz i
/// rozsyla do wszystkich klientow. Wolny klient (pelna kolejka) dostaje
/// zamiast zaleglosci swieze "init", wiec nie blokuje reszty.
pub struct Hub {
    bridge: Arc<Bridge>,
    clients: Mutex<Vec<Arc<ClientQueue>>>,
}

impl Hub {
    pub fn new(bridge: Arc<Bridge>) -> Hub {
        Hub { bridge, clients: Mutex::new(Vec::new()) }
    }

    pub fn bridge(&self) -> &Arc<Bridge> {
        &self.bridge
    }

    /// Nowy klient: kolejka z "init" na poczatku.
    pub fn register(&self) -> Arc<ClientQueue> {
        let queue = Arc::new(ClientQueue::new());
        let mut clients = self.clients.lock().unwrap();
        queue.push(encode(&self.bridge.init_message()).into());
        clients.push(queue.clone());
        queue
    }

    pub fn unregister(&self, queue: &Arc<ClientQueue>) {
        self.clients.lock().unwrap().retain(|q| !Arc::ptr_eq(q, queue));
    }

    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }

    /// Jeden przebieg nadawcy (osobno, zeby dalo sie testowac bez watku).
    pub fn tick(&self) -> Option<Value> {
        let clients = self.clients.lock().unwrap();
        let message = self.bridge.next_update()?;
        if clients.is_empty() {
            return Some(message);
        }
        let data: Arc<str> = encode(&message).into();
        let mut resync: Option<Arc<str>> = None;
        for queue in clients.iter() {
            let mut items = queue.items.lock().unwrap();
            if items.len() >= CLIENT_QUEUE {
                let init = resync.get_or_insert_with(|| encode(&self.bridge.init_message()).into()).clone();
                items.clear();
                items.push_back(init);
            } else {
                items.push_back(data.clone());
            }
            drop(items);
            queue.notify.notify_one();
        }
        Some(message)
    }

    /// Konczy strumienie wszystkich klientow.
    pub fn close_all(&self) {
        for queue in self.clients.lock().unwrap().iter() {
            queue.close();
        }
    }
}

/// Wyrejestrowuje klienta, gdy przegladarka sie rozlaczy.
struct ClientGuard {
    hub: Arc<Hub>,
    queue: Arc<ClientQueue>,
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.hub.unregister(&self.queue);
    }
}

// --------------------------------------------------------------- serwer

#[derive(Clone)]
struct AppState {
    hub: Arc<Hub>,
    commands: Arc<dyn CommandSink>,
}

/// Router panelu (osobno, zeby dalo sie testowac bez gniazda).
pub fn router(hub: Arc<Hub>, commands: Arc<dyn CommandSink>) -> Router {
    Router::new().fallback(dispatch).with_state(AppState { hub, commands })
}

async fn dispatch(State(state): State<AppState>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    if method == Method::GET {
        match path.as_str() {
            "/" | "/index.html" => serve_static("index.html", request.headers()),
            "/stream" => serve_stream(state.hub),
            p if p.starts_with("/static/") => serve_static(&p["/static/".len()..], request.headers()),
            _ => not_found(),
        }
    } else if method == Method::POST {
        if path == "/api/key" {
            post_key(state, request).await
        } else {
            not_found()
        }
    } else {
        send(StatusCode::NOT_IMPLEMENTED, "text/plain; charset=utf-8", "Unsupported method".into())
    }
}

fn send(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap());
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

fn not_found() -> Response {
    send(StatusCode::NOT_FOUND, "text/plain; charset=utf-8", "nie znaleziono".into())
}

fn json_response(status: StatusCode, pairs: &[(&str, Value)]) -> Response {
    send(status, "application/json; charset=utf-8", py_json_object(pairs).into_bytes())
}

/// Plik frontendu z ETag (skrot tresci): przy ponownym wejsciu przegladarka
/// dostaje 304 zamiast calego pliku.
fn serve_static(relative: &str, headers: &HeaderMap) -> Response {
    if !safe_relative(relative) {
        return not_found();
    }
    let Some(file) = StaticFiles::get(relative) else {
        return not_found();
    };
    let hash = file.metadata.sha256_hash();
    let etag = format!("\"{}\"", hash[..12].iter().map(|b| format!("{b:02x}")).collect::<String>());
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|tag| tag.trim().trim_start_matches("W/") == etag));
    let mut response = if fresh {
        send(StatusCode::NOT_MODIFIED, content_type(relative), Vec::new())
    } else {
        send(StatusCode::OK, content_type(relative), file.data.into_owned())
    };
    response.headers_mut().insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
    response
}

fn serve_stream(hub: Arc<Hub>) -> Response {
    let queue = hub.register();
    let guard = ClientGuard { hub, queue };
    let stream = futures_util::stream::unfold((guard, false), |(guard, started)| async move {
        if !started {
            return Some((Ok::<String, Infallible>("retry: 1000\n\n".to_string()), (guard, true)));
        }
        let queue = guard.queue.clone();
        loop {
            if let Some(data) = queue.try_pop() {
                return Some((Ok(format!("data: {data}\n\n")), (guard, true)));
            }
            if queue.is_closed() {
                return None;
            }
            let woke = tokio::select! {
                _ = queue.notify.notified() => true,
                _ = tokio::time::sleep(KEEPALIVE) => false,
            };
            if !woke {
                return Some((Ok(": keepalive\n\n".to_string()), (guard, true)));
            }
        }
    });
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// Komendy tylko ze strony panelu (ochrona przed obcymi stronami w przegladarce).
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let origin = origin.to_str().unwrap_or("");
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    origin_netloc(origin) == host
}

async fn post_key(state: AppState, request: Request) -> Response {
    let headers = request.headers();
    if !same_origin(headers) {
        return json_response(StatusCode::FORBIDDEN, &[("ok", json!(false)), ("error", json!("obce zrodlo"))]);
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if content_type != "application/json" {
        return json_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            &[("ok", json!(false)), ("error", json!("wymagany application/json"))],
        );
    }
    let length: i64 = match headers.get(header::CONTENT_LENGTH) {
        None => 0,
        Some(v) => v.to_str().ok().and_then(|s| s.trim().parse().ok()).unwrap_or(-1),
    };
    let bad_length = || json_response(StatusCode::BAD_REQUEST, &[("ok", json!(false)), ("error", json!("zla dlugosc"))]);
    if !(0 < length && length <= MAX_BODY as i64) {
        return bad_length();
    }
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_BODY).await else {
        return bad_length();
    };
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let Some(Value::Object(object)) = parsed else {
        return json_response(StatusCode::BAD_REQUEST, &[("ok", json!(false)), ("error", json!("zly JSON"))]);
    };
    let key = match object.get("key") {
        Some(Value::String(k)) if ALLOWED_KEYS.contains(&k.as_str()) => k.clone(),
        _ => {
            return json_response(StatusCode::BAD_REQUEST, &[("ok", json!(false)), ("error", json!("nieznany klawisz"))])
        }
    };
    handle_key(state.commands.as_ref(), &key);
    json_response(StatusCode::OK, &[("ok", json!(true)), ("key", json!(key))])
}

/// Gniazdo z TCP_NODELAY na kazdym polaczeniu (axum domyslnie go nie ustawia).
/// Bez tego algorytm Nagle'a razem z opoznionym ACK klienta przetrzymuje male
/// wiadomosci SSE i konce odpowiedzi nawet ~200 ms: lokalnie tego nie widac,
/// ale na innych urzadzeniach w sieci panel sie tnie i wolno wczytuje.
pub(crate) fn nodelay(listener: tokio::net::TcpListener) -> TapIo<tokio::net::TcpListener, fn(&mut tokio::net::TcpStream)> {
    fn set(stream: &mut tokio::net::TcpStream) {
        let _ = stream.set_nodelay(true);
    }
    listener.tap_io(set as fn(&mut tokio::net::TcpStream))
}

/// HTTP + SSE w watkach w tle (wlasny runtime tokio). Port 0 = wolny port (testy).
pub struct PanelServer {
    hub: Arc<Hub>,
    commands: Arc<dyn CommandSink>,
    rate_hz: f64,
    addr: SocketAddr,
    listener: Option<std::net::TcpListener>,
    runtime: Option<Runtime>,
    shutdown: watch::Sender<bool>,
}

impl PanelServer {
    /// Otwiera gniazdo od razu (blad portu widac przed startem reszty).
    pub fn bind(bridge: Arc<Bridge>, commands: Arc<dyn CommandSink>, host: &str, port: u16) -> io::Result<PanelServer> {
        let listener = std::net::TcpListener::bind((host, port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("panel-http")
            .enable_all()
            .build()?;
        Ok(PanelServer {
            hub: Arc::new(Hub::new(bridge)),
            commands,
            rate_hz: RATE_HZ,
            addr,
            listener: Some(listener),
            runtime: Some(runtime),
            shutdown: watch::channel(false).0,
        })
    }

    /// Czestotliwosc nadawcy (domyslnie 15 Hz).
    pub fn with_rate(mut self, rate_hz: f64) -> PanelServer {
        self.rate_hz = rate_hz;
        self
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Adres panelu do pokazania (localhost dla 127.0.0.1 i 0.0.0.0).
    pub fn url(&self) -> String {
        display_url(&self.addr)
    }

    /// Uruchamia serwer i nadawce w tle.
    pub fn start(&mut self) -> io::Result<()> {
        let (Some(listener), Some(runtime)) = (self.listener.take(), self.runtime.as_ref()) else {
            return Ok(());
        };
        let _enter = runtime.enter();
        let listener = nodelay(tokio::net::TcpListener::from_std(listener)?);
        let app = router(self.hub.clone(), self.commands.clone());
        let mut stop = self.shutdown.subscribe();
        runtime.spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stop.wait_for(|v| *v).await;
                })
                .await;
        });
        let hub = self.hub.clone();
        let mut stop = self.shutdown.subscribe();
        let period = Duration::from_secs_f64(1.0 / self.rate_hz);
        runtime.spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = interval.tick() => { hub.tick(); }
                    _ = stop.wait_for(|v| *v) => break,
                }
            }
        });
        Ok(())
    }

    /// Zatrzymuje nadawce, konczy strumienie i serwer.
    pub fn stop(&mut self) {
        let _ = self.shutdown.send(true);
        self.hub.close_all();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl Drop for PanelServer {
    fn drop(&mut self) {
        self.stop();
    }
}
