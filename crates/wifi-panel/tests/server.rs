//! Testy serwera panelu: pliki, komendy i strumien SSE (port 0, bez przegladarki).
//! Port frontend/tests/test_server.py.

mod common;

use std::sync::Arc;

use serde_json::Value;
use wifi_panel::bridge::Bridge;
use wifi_panel::server::{Hub, PanelServer, CLIENT_QUEUE};
use wifi_sensing::model::{Command, CommandSink};

use common::{get, obs, open_stream, next_data, request, FakeCommands, FakeView};

fn start_server() -> (PanelServer, Arc<FakeCommands>) {
    let commands = Arc::new(FakeCommands::default());
    let bridge = Arc::new(Bridge::new(FakeView::new(None, 0.0), ""));
    let mut server = PanelServer::bind(bridge, commands.clone() as Arc<dyn CommandSink>, "127.0.0.1", 0).unwrap();
    server.start().unwrap();
    (server, commands)
}

fn post_key(server: &PanelServer, body: &[u8], content_type: &str, origin: Option<&str>) -> u16 {
    let mut headers = vec![("Content-Type", content_type)];
    if let Some(origin) = origin {
        headers.push(("Origin", origin));
    }
    request(server.local_addr(), "POST", "/api/key", body, &headers).status
}

#[test]
fn static_files() {
    let (server, _) = start_server();
    let addr = server.local_addr();
    let res = get(addr, "/");
    assert_eq!(res.status, 200);
    assert!(res.header("content-type").unwrap().starts_with("text/html"));
    assert!(res.text().contains("Wi-Fi Sensing"));
    assert_eq!(res.header("cache-control"), Some("no-cache"));
    assert_eq!(res.header("x-content-type-options"), Some("nosniff"));
    let res = get(addr, "/static/js/app.js");
    assert_eq!(res.status, 200);
    assert!(res.header("content-type").unwrap().starts_with("text/javascript"));
    let res = get(addr, "/static/css/app.css");
    assert_eq!(res.header("content-type"), Some("text/css; charset=utf-8"));
    assert_eq!(get(addr, "/index.html").status, 200);
    assert_eq!(get(addr, "/static/../Cargo.toml").status, 404);
    assert_eq!(get(addr, "/static/%2e%2e/Cargo.toml").status, 404);
    assert_eq!(get(addr, "/static/..%2f..%2fCargo.toml").status, 404);
    assert_eq!(get(addr, "/static/nie-ma.js").status, 404);
    let res = get(addr, "/nie-ma");
    assert_eq!(res.status, 404);
    assert_eq!(res.text(), "nie znaleziono");
    assert_eq!(get(addr, "/api/key").status, 404);
    assert!(server.url().starts_with("http://localhost:"));
}

#[test]
fn static_files_revalidate_with_etag() {
    let (server, _) = start_server();
    let addr = server.local_addr();
    let res = get(addr, "/static/css/app.css");
    let etag = res.header("etag").expect("brak ETag").to_string();
    let res = request(addr, "GET", "/static/css/app.css", b"", &[("If-None-Match", &etag)]);
    assert_eq!(res.status, 304);
    assert!(res.body.is_empty());
    let res = request(addr, "GET", "/static/css/app.css", b"", &[("If-None-Match", "\"inny\"")]);
    assert_eq!(res.status, 200);
}

#[test]
fn keys_send_pipeline_commands() {
    let (server, commands) = start_server();
    for key in ["k", "1", "0"] {
        let body = format!(r#"{{"key": "{key}"}}"#);
        let res = request(server.local_addr(), "POST", "/api/key", body.as_bytes(), &[("Content-Type", "application/json")]);
        assert_eq!(res.status, 200);
        assert_eq!(res.text(), format!(r#"{{"ok": true, "key": "{key}"}}"#));
    }
    // Origin z tym samym host:port co Host jest w porzadku
    let origin = format!("http://{}", server.local_addr());
    assert_eq!(post_key(&server, br#"{"key": "2"}"#, "application/json; charset=utf-8", Some(&origin)), 200);
    assert_eq!(
        *commands.sent.lock().unwrap(),
        vec![
            Command::StartCalibration,
            Command::SetLabel("OBECNOSC_RUCH".into()),
            Command::SetLabel("PUSTO".into()),
            Command::SetLabel("OBECNOSC_BEZ_RUCHU".into()),
        ]
    );
}

#[test]
fn bad_commands_are_rejected() {
    let (server, commands) = start_server();
    assert_eq!(post_key(&server, br#"{"key": "x"}"#, "application/json", None), 400);
    assert_eq!(post_key(&server, br#"{"klucz": "k"}"#, "application/json", None), 400);
    assert_eq!(post_key(&server, b"nie json", "application/json", None), 400);
    assert_eq!(post_key(&server, br#"["k"]"#, "application/json", None), 400);
    assert_eq!(post_key(&server, b"", "application/json", None), 400);
    assert_eq!(post_key(&server, &vec![b' '; 2000], "application/json", None), 400);
    assert_eq!(post_key(&server, br#"{"key": "k"}"#, "text/plain", None), 415);
    let res = request(server.local_addr(), "POST", "/api/key", br#"{"key": "k"}"#,
                      &[("Content-Type", "application/json"), ("Origin", "http://obca.strona")]);
    assert_eq!(res.status, 403);
    assert_eq!(res.text(), r#"{"ok": false, "error": "obce zrodlo"}"#);
    assert_eq!(request(server.local_addr(), "POST", "/inne", b"{}", &[]).status, 404);
    assert!(commands.sent.lock().unwrap().is_empty());
}

#[test]
fn stream_starts_with_init() {
    let (server, _) = start_server();
    let (head, mut reader) = open_stream(server.local_addr(), "/stream");
    let head = head.to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(head.contains("content-type: text/event-stream; charset=utf-8"));
    assert!(head.contains("cache-control: no-store"));
    assert!(head.contains("x-accel-buffering: no"));
    let message: Value = serde_json::from_str(&next_data(&mut reader)).unwrap();
    assert_eq!(message["type"], "init");
    assert!(message.get("status").is_some());
    assert_eq!(server.hub().client_count(), 1);
}

#[test]
fn stream_delivers_ticks() {
    let commands = Arc::new(FakeCommands::default());
    let bridge = Arc::new(Bridge::new(FakeView::new(None, 0.0), ""));
    let mut server = PanelServer::bind(bridge.clone(), commands as Arc<dyn CommandSink>, "127.0.0.1", 0).unwrap();
    server.start().unwrap();
    let (_, mut reader) = open_stream(server.local_addr(), "/stream");
    let init: Value = serde_json::from_str(&next_data(&mut reader)).unwrap();
    assert_eq!(init["type"], "init");
    bridge.observe(&obs(1.0));
    let tick: Value = loop {
        let m: Value = serde_json::from_str(&next_data(&mut reader)).unwrap();
        if m.get("frames").is_some() {
            break m;
        }
    };
    assert_eq!(tick["type"], "tick");
    assert_eq!(tick["frames"][0][0], 1);
    server.stop();
}

#[test]
fn slow_client_gets_fresh_init_instead_of_backlog() {
    let bridge = Arc::new(Bridge::new(FakeView::new(None, 0.0), ""));
    let hub = Hub::new(bridge.clone());
    let queue = hub.register(); // klient, ktory nic nie czyta
    for i in 1..=200 {
        // wiecej przyrostow, niz miesci kolejka klienta
        let mut o = obs(i as f64 * 0.1);
        o.frame = o.frame.with_amplitudes(vec![0.0; 4], None);
        bridge.observe(&o);
        hub.tick();
    }
    let mut messages: Vec<Value> = Vec::new();
    while let Some(data) = queue.try_pop() {
        messages.push(serde_json::from_str(&data).unwrap());
    }
    assert!(messages.len() <= CLIENT_QUEUE);
    // Zaleglosci zastapione swiezym "init", potem przyrosty bez dziur i duplikatow
    assert_eq!(messages[0]["type"], "init");
    let last_in_init = messages[0]["frames"].as_array().unwrap().last().unwrap()[0].as_u64().unwrap();
    let after: Vec<u64> = messages[1..]
        .iter()
        .flat_map(|m| m["frames"].as_array().unwrap().iter().map(|f| f[0].as_u64().unwrap()).collect::<Vec<_>>())
        .collect();
    assert_eq!(after, ((last_in_init + 1)..=200).collect::<Vec<_>>());
}

#[test]
fn port_in_use_is_reported() {
    let (server, _) = start_server();
    let port = server.local_addr().port();
    let bridge = Arc::new(Bridge::new(FakeView::new(None, 0.0), ""));
    let commands = Arc::new(FakeCommands::default()) as Arc<dyn CommandSink>;
    assert!(PanelServer::bind(bridge, commands, "127.0.0.1", port).is_err());
}
