//! Skladanie panelu: Monitor (watek przetwarzania) + most + serwer panelu
//! (+ latarka telefonu). Przebieg jak `wifi_sensing::app::run_monitor`, tylko
//! zamiast konsoli bez okna jest panel w przegladarce.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wifi_sensing::app::{recording_path, Monitor};
use wifi_sensing::config::Config;
use wifi_sensing::model::{CommandSink, Event, Observation};
use wifi_sensing::sources::Source;
use wifi_sensing::Log;

use crate::bridge::{Bridge, PipelineView};
use crate::server::PanelServer;
use crate::torch::PhoneTorch;
use crate::torch_sync::{TorchControl, TorchSync, OFF_DELAY_S};

/// Opcje panelu z linii polecen.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelOptions {
    /// adres serwera panelu (127.0.0.1; 0.0.0.0 = widoczny w sieci)
    pub host: String,
    pub port: u16,
    /// otworzyc przegladarke automatycznie
    pub open_browser: bool,
    /// czas rzeczywisty do konca (None = do Ctrl+C)
    pub duration: Option<Duration>,
    /// port latarki telefonu (None = bez latarki)
    pub torch_port: Option<u16>,
}

impl Default for PanelOptions {
    fn default() -> PanelOptions {
        PanelOptions {
            host: crate::HTTP_HOST.to_string(),
            port: crate::HTTP_PORT,
            open_browser: true,
            duration: None,
            torch_port: Some(crate::TORCH_PORT),
        }
    }
}

/// Serwer latarki w tle albo None, gdy sie nie da.
fn start_torch(port: u16, host: &str, log: &Log) -> Option<PhoneTorch> {
    match PhoneTorch::start(host, port, log.clone()) {
        Ok(torch) => Some(torch),
        Err(e) => {
            log(&format!(
                "[UWAGA] Latarka nie wystartowala na {host}:{port}: {e} \
                 (inny port: --torch-port, bez latarki: --no-torch)"
            ));
            None
        }
    }
}

/// Monitor + most + serwer panelu (+ latarka). Zwraca kod wyjscia.
pub fn run_panel(
    cfg: Config,
    source: Box<dyn Source>,
    opts: PanelOptions,
    log: Log,
    interrupted: Arc<AtomicBool>,
) -> i32 {
    let mut monitor = match Monitor::new(cfg.clone(), source, log.clone(), true) {
        Ok(monitor) => monitor,
        Err(e) => {
            log(&format!("[BLAD] Konfiguracja: {e}"));
            return 2;
        }
    };
    let handle = monitor.handle();
    let bridge = Arc::new(Bridge::new(Arc::new(handle.clone()) as Arc<dyn PipelineView>, monitor.source_id()));
    {
        let pipeline = monitor.pipeline_mut();
        let b = bridge.clone();
        pipeline.add_observer(Box::new(move |obs: &Observation| b.observe(obs)));
        let b = bridge.clone();
        pipeline.bus.subscribe(Box::new(move |event: &mut Event| b.on_event(event)));
    }

    let mut server = match PanelServer::bind(bridge, Arc::new(handle) as Arc<dyn CommandSink>, &opts.host, opts.port) {
        Ok(server) => server,
        Err(e) => {
            log(&format!("[BLAD] Nie mozna uruchomic panelu na {}:{}: {e}", opts.host, opts.port));
            log("Wybierz inny port opcja --http-port");
            return 1;
        }
    };

    let torch = opts.torch_port.and_then(|port| start_torch(port, &opts.host, &log));
    if let Some(torch) = &torch {
        let mut sync = TorchSync::new(Arc::new(torch.clone()) as Arc<dyn TorchControl>, OFF_DELAY_S, log.clone());
        monitor.pipeline_mut().add_observer(Box::new(move |obs: &Observation| sync.observe(obs)));
    }

    let code = run_inner(&cfg, &mut monitor, &mut server, torch.as_ref(), &opts, &log, &interrupted);

    monitor.stop();
    if let Some(torch) = &torch {
        torch.set_anybody_here(false);
        torch.stop();
    }
    server.stop();
    log("Panel zatrzymany. Do widzenia!");
    match code {
        Some(code) => code,
        None if monitor.failed() => 1,
        None => 0,
    }
}

/// Czesc "try" z cli.py: Some(kod) = wczesny koniec z bledem.
fn run_inner(
    cfg: &Config,
    monitor: &mut Monitor,
    server: &mut PanelServer,
    torch: Option<&PhoneTorch>,
    opts: &PanelOptions,
    log: &Log,
    interrupted: &Arc<AtomicBool>,
) -> Option<i32> {
    // Nagrywanie startuje przed kalibracja, zeby kalibracja tez byla w pliku
    if cfg.recording.enabled {
        let path = recording_path(Path::new(&cfg.output.recordings_dir), &cfg.recording.name);
        if let Err(e) = monitor.start_recording(&path, cfg.recording.note.as_deref(), &cfg.recording.label) {
            log(&format!("[BLAD] Nie udalo sie rozpoczac nagrywania {}: {e}", path.display()));
            return Some(1);
        }
    }
    match cfg.calibration.load.as_deref().filter(|p| !p.is_empty()) {
        Some(path) => {
            if let Err(e) = monitor.load_calibration(Path::new(path)) {
                log(&format!("[BLAD] Nie udalo sie wczytac kalibracji {path}: {e}"));
                return Some(1);
            }
        }
        None => monitor.start_calibration(),
    }

    if let Err(e) = server.start() {
        log(&format!("[BLAD] Nie mozna uruchomic panelu na {}:{}: {e}", opts.host, opts.port));
        return Some(1);
    }
    let url = server.url();
    log(&format!("[PANEL] Panel dziala pod adresem {url}  (Ctrl+C konczy)"));
    log("[PANEL] Klawisze w panelu: K = kalibracja, 0/1/2 = etykieta pusto/ruch/bez ruchu");
    if let (Some(_), Some(port)) = (torch, opts.torch_port) {
        log(&format!(
            "[LATARKA] Telefon przez USB: adb reverse tcp:{port} tcp:{port}, \
             potem http://localhost:{port} w Chrome i Start"
        ));
    }
    log("");
    monitor.start();
    if opts.open_browser {
        let _ = open::that_detached(&url);
    }
    let is_interrupted = || interrupted.load(Ordering::SeqCst);
    monitor.wait(opts.duration, &is_interrupted);
    if !is_interrupted() && !monitor.running() && opts.duration.is_none() {
        log("[PANEL] Zrodlo danych zakonczylo sie; panel pokazuje ostatni stan. Ctrl+C konczy.");
        while !is_interrupted() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    None
}
