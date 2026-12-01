//! Linia polecen: wifi-sensing <monitor | simulate | evaluate | experiment | torch>
//!
//! - monitor / simulate: potok na zywo z odbiornika ESP32 albo z symulatora;
//!   domyslnie z panelem webowym (http://localhost:8080) i latarka telefonu,
//!   z --no-gui tylko konsola (koniec razem ze zrodlem).
//! - evaluate / experiment: ocena detektora na nagraniach i przeglad parametrow.
//! - torch: sama latarka telefonu (spacja przelacza, q konczy).
//!
//! Komendy uruchamiac z katalogu glownego repozytorium (configs/default.toml,
//! foldery zdarzenia/, kalibracje/, nagrania/ sa wzgledne).

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};

use wifi_sensing::app::run_monitor;
use wifi_sensing::config::{load_config, set_path, Config, ConfigError};
use wifi_sensing::simulator::parse_scenario;
use wifi_sensing::sources::{list_serial_ports, SerialSource, SimulatorParams, SimulatorSource, Source};
use wifi_sensing::{stdout_log, Log};

const LABEL_CHOICES: [&str; 3] = ["PUSTO", "OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU"];

#[derive(Parser)]
#[command(
    name = "wifi-sensing",
    version,
    about = "Wi-Fi Sensing: wykrywanie obecnosci na podstawie CSI z ESP32"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Monitoring na zywo z odbiornika ESP32 (panel webowy albo konsola)
    Monitor(MonitorArgs),
    /// Monitoring na danych z symulatora (demo bez sprzetu)
    Simulate(SimulateArgs),
    /// Ocena wykrywania na nagraniach (dokladnosc, falszywe alarmy, opoznienia)
    Evaluate(EvaluateCli),
    /// Przeglad parametrow na nagraniach (tabela do README)
    Experiment(ExperimentCli),
    /// Sama latarka telefonu: spacja przelacza, q konczy
    Torch(TorchArgs),
}

#[derive(Args)]
struct CommonArgs {
    /// Plik TOML z ustawieniami (nadpisuje configs/default.toml)
    #[arg(long, value_name = "PLIK")]
    config: Option<PathBuf>,
    /// Folder na pliki JSON ze zdarzeniami (domyslnie zdarzenia)
    #[arg(long)]
    events_dir: Option<String>,
    /// Folder, do ktorego zapisywane sa kalibracje (domyslnie kalibracje)
    #[arg(long)]
    calibration_dir: Option<String>,
    /// Wczytaj kalibracje z pliku JSON zamiast kalibrowac od nowa
    #[arg(long, value_name = "PLIK")]
    load_calibration: Option<String>,
    /// Czas pomiaru pustego pokoju w s (domyslnie 30)
    #[arg(long)]
    calib_seconds: Option<f64>,
    /// Czas na wyjscie z pokoju przed kalibracja w s (domyslnie 10)
    #[arg(long)]
    calib_delay: Option<f64>,
    /// Dlugosc okna analizy w s (domyslnie 1)
    #[arg(long)]
    window: Option<f64>,
    /// Mnoznik progow ponad poziom szumu pustego pokoju (domyslnie 1.5)
    #[arg(long)]
    margin: Option<f64>,
    /// Ile ocen z rzedu potrzeba do zmiany stanu (domyslnie 3)
    #[arg(long)]
    confirmations: Option<i64>,
    /// Nagrywaj wszystkie surowe linie do <recordings-dir>/<NAZWA>_<data>.tsv
    #[arg(long, value_name = "NAZWA", num_args = 0..=1, default_missing_value = "nagranie")]
    record: Option<String>,
    /// Folder na nagrania (domyslnie nagrania)
    #[arg(long)]
    recordings_dir: Option<String>,
    /// Poczatkowa etykieta nagrania (prawdziwy stan pokoju, domyslnie PUSTO)
    #[arg(long, value_parser = LABEL_CHOICES)]
    label: Option<String>,
    /// Opis scenariusza zapisywany w nagraniu, np. 'zaklocenia: 2 dodatkowe ESP32'
    #[arg(long)]
    note: Option<String>,
    /// Bez panelu webowego (tylko konsola; konczy sie razem ze zrodlem danych)
    #[arg(long)]
    no_gui: bool,
    /// Zakoncz po tylu sekundach: monitor - czas rzeczywisty; simulate - czas symulacji
    #[arg(long, value_name = "S")]
    duration: Option<f64>,
}

#[derive(Args)]
struct PanelArgs {
    /// Adres serwera panelu (0.0.0.0 = widoczny w sieci lokalnej)
    #[arg(long, default_value = "127.0.0.1")]
    http_host: String,
    /// Port serwera panelu
    #[arg(long, default_value_t = 8080)]
    http_port: u16,
    /// Nie otwieraj przegladarki automatycznie
    #[arg(long)]
    no_browser: bool,
    /// Port strony latarki dla telefonu
    #[arg(long, default_value_t = wifi_panel::TORCH_PORT)]
    torch_port: u16,
    /// Nie uruchamiaj latarki telefonu
    #[arg(long)]
    no_torch: bool,
}

#[derive(Args)]
struct MonitorArgs {
    /// Port szeregowy odbiornika, np. COM3, /dev/ttyUSB0, /dev/cu.SLAB_USBtoUART
    #[arg(long)]
    port: Option<String>,
    /// Predkosc portu, musi zgadzac sie z ESP32 (domyslnie 921600)
    #[arg(long)]
    baudrate: Option<u32>,
    #[command(flatten)]
    common: CommonArgs,
    #[command(flatten)]
    panel: PanelArgs,
}

#[derive(Args)]
struct SimulateArgs {
    /// Ziarno generatora (domyslnie 1)
    #[arg(long)]
    seed: Option<i64>,
    /// Pakiety na sekunde (domyslnie 10)
    #[arg(long)]
    rate: Option<f64>,
    /// Tempo: 1 = czas rzeczywisty, 5 = piec razy szybciej, 0 = bez czekania
    #[arg(long)]
    speed: Option<f64>,
    /// Scenariusz, np. '0:pusto,45:ruch,60:bez_ruchu,85:pusto' (stan: pusto/ruch/bez_ruchu albo 0/1/2)
    #[arg(long, value_name = "CZAS:STAN,...")]
    scenario: Option<String>,
    /// Bez linii RSSI/logow/uszkodzonych pakietow
    #[arg(long)]
    no_extras: bool,
    /// Nie wpisuj etykiet ze scenariusza (tylko klawisze 0/1/2)
    #[arg(long)]
    no_auto_labels: bool,
    #[command(flatten)]
    common: CommonArgs,
    #[command(flatten)]
    panel: PanelArgs,
}

#[derive(Args)]
struct EvaluateCli {
    /// Pliki nagran (.tsv), mozna podac wzorzec np. "nagrania/*.tsv"
    #[arg(required = true, value_name = "nagrania")]
    recordings: Vec<String>,
    /// Uzyj tej kalibracji (JSON) zamiast kalibracji z nagrania
    #[arg(long, conflicts_with = "calib_recording")]
    calibration: Option<PathBuf>,
    /// Skalibruj na calym innym nagraniu (pustego pokoju)
    #[arg(long)]
    calib_recording: Option<PathBuf>,
    /// Nadpisz dlugosc okna (s)
    #[arg(long)]
    window: Option<f64>,
    /// Nadpisz margines progow
    #[arg(long)]
    margin: Option<f64>,
    /// Nadpisz liczbe potwierdzen
    #[arg(long)]
    confirmations: Option<i64>,
    /// Nadpisz percentyl szumu z kalibracji
    #[arg(long)]
    percentile: Option<f64>,
    /// Ile sekund po zmianie etykiety nie oceniac
    #[arg(long, default_value_t = wifi_eval::metrics::DEFAULT_TOLERANCE_S)]
    tolerance: f64,
    /// Zapisz wyniki do pliku JSON
    #[arg(long)]
    json: Option<PathBuf>,
    /// Zapisz wykres <nagranie>_ocena.svg obok kazdego nagrania
    #[arg(long)]
    plot: bool,
    /// Zapisz wykresy w tym folderze zamiast obok nagran (wlacza --plot)
    #[arg(long, value_name = "FOLDER")]
    plot_dir: Option<PathBuf>,
}

#[derive(Args)]
struct ExperimentCli {
    /// Pliki nagran (.tsv), mozna podac wzorzec np. "nagrania/*.tsv"
    #[arg(required = true, value_name = "nagrania")]
    recordings: Vec<String>,
    /// Klucz konfiguracji i wartosci, np. detectors.presence.margin=1.5,2,3 (mozna powtarzac)
    #[arg(long, value_name = "KLUCZ=W1,W2")]
    grid: Vec<String>,
    /// Kalibracja (JSON) zamiast kalibracji z nagran
    #[arg(long, conflicts_with = "calib_recording")]
    calibration: Option<PathBuf>,
    /// Skalibruj na calym innym nagraniu (pustego pokoju)
    #[arg(long)]
    calib_recording: Option<PathBuf>,
    /// Ile sekund po zmianie etykiety nie oceniac
    #[arg(long, default_value_t = wifi_eval::metrics::DEFAULT_TOLERANCE_S)]
    tolerance: f64,
    /// Zapisz tabele jako Markdown
    #[arg(long)]
    out_md: Option<PathBuf>,
    /// Zapisz tabele jako CSV
    #[arg(long)]
    out_csv: Option<PathBuf>,
    /// Zapisz pelne wyniki do pliku JSON
    #[arg(long)]
    json: Option<PathBuf>,
}

#[derive(Args)]
struct TorchArgs {
    /// Port HTTP strony latarki
    #[arg(long, default_value_t = wifi_panel::TORCH_PORT)]
    port: u16,
    /// Adres serwera (domyslnie wszystkie interfejsy)
    #[arg(long, default_value = "0.0.0.0")]
    host: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let code = match cli.command {
        Command::Monitor(args) => run_monitor_command(args),
        Command::Simulate(args) => run_simulate_command(args),
        Command::Evaluate(args) => wifi_eval::commands::run_evaluate(&wifi_eval::commands::EvaluateArgs {
            recordings: args.recordings,
            calibration: args.calibration,
            calib_recording: args.calib_recording,
            window: args.window,
            margin: args.margin,
            confirmations: args.confirmations,
            percentile: args.percentile,
            tolerance: args.tolerance,
            json: args.json,
            plot: args.plot,
            plot_dir: args.plot_dir,
        }),
        Command::Experiment(args) => {
            wifi_eval::commands::run_experiment_command(&wifi_eval::commands::ExperimentArgs {
                recordings: args.recordings,
                grid: args.grid,
                calibration: args.calibration,
                calib_recording: args.calib_recording,
                tolerance: args.tolerance,
                out_md: args.out_md,
                out_csv: args.out_csv,
                json: args.json,
            })
        }
        Command::Torch(args) => run_torch_command(args),
    };
    ExitCode::from(code.clamp(0, 255) as u8)
}

// ---------------------------------------------------------------- konfiguracja

/// Konfiguracja z plikow + nadpisania z opcji (None = nie nadpisuj).
fn config_from_args(common: &CommonArgs, extra: Vec<(&'static str, Option<Value>)>) -> Result<Config, ConfigError> {
    let str_value = |v: &Option<String>| v.as_ref().map(|s| json!(s));
    let mut overrides: Vec<(&str, Option<Value>)> = vec![
        ("output.events_dir", str_value(&common.events_dir)),
        ("output.calibration_dir", str_value(&common.calibration_dir)),
        ("output.recordings_dir", str_value(&common.recordings_dir)),
        ("calibration.load", str_value(&common.load_calibration)),
        ("calibration.duration_s", common.calib_seconds.map(|v| json!(v))),
        ("calibration.delay_s", common.calib_delay.map(|v| json!(v))),
        ("detectors.presence.window_s", common.window.map(|v| json!(v))),
        ("detectors.presence.margin", common.margin.map(|v| json!(v))),
        ("detectors.presence.confirmations", common.confirmations.map(|v| json!(v))),
        ("recording.label", str_value(&common.label)),
        ("recording.note", str_value(&common.note)),
    ];
    overrides.extend(extra);
    let mut cfg = load_config(common.config.as_deref(), &overrides, true)?;
    if let Some(name) = &common.record {
        cfg.recording.enabled = true;
        cfg.recording.name = name.clone();
    }
    Ok(cfg)
}

/// Flaga ustawiana przez Ctrl+C (sprawdzana w petlach oczekiwania).
fn interrupt_flag() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let handler_flag = flag.clone();
    if let Err(e) = ctrlc::set_handler(move || handler_flag.store(true, Ordering::SeqCst)) {
        eprintln!("[UWAGA] Nie udalo sie obsluzyc Ctrl+C: {e}");
    }
    flag
}

fn banner(title: &str) {
    println!("=== {title} ===");
    println!("Nacisnij Ctrl+C, aby zatrzymac");
    println!();
}

/// Liczba jak Python "{:g}" w prostych przypadkach (15.0 -> "15", 1.5 -> "1.5").
fn fmt_g(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// Wspolny koniec monitor/simulate: panel webowy albo sama konsola.
fn run_live(cfg: Config, source: Box<dyn Source>, common: &CommonArgs, panel: &PanelArgs, duration: Option<Duration>) -> i32 {
    let log: Log = stdout_log();
    let interrupted = interrupt_flag();
    if common.no_gui {
        let flag = interrupted.clone();
        return run_monitor(cfg, source, duration, log, &move || flag.load(Ordering::SeqCst));
    }
    let options = wifi_panel::PanelOptions {
        host: panel.http_host.clone(),
        port: panel.http_port,
        open_browser: !panel.no_browser,
        duration,
        torch_port: if panel.no_torch { None } else { Some(panel.torch_port) },
    };
    wifi_panel::run_panel(cfg, source, options, log, interrupted)
}

// ---------------------------------------------------------------- polecenia

fn run_monitor_command(args: MonitorArgs) -> i32 {
    let extra = vec![
        ("serial.port", args.port.as_ref().map(|s| json!(s))),
        ("serial.baudrate", args.baudrate.map(|v| json!(v))),
    ];
    let cfg = match config_from_args(&args.common, extra) {
        Ok(cfg) => cfg,
        Err(e) => {
            println!("[BLAD] Konfiguracja: {e}");
            return 2;
        }
    };
    banner("Laboratorium Wi-Fi Sensing (Rust)");
    let Some(port) = cfg.serial.port.clone().filter(|p| !p.is_empty()) else {
        println!("[BLAD] Podaj port odbiornika: --port <PORT> (albo [serial] port w pliku --config)");
        let ports = list_serial_ports();
        if ports.is_empty() {
            println!("Nie znaleziono portow szeregowych");
        } else {
            println!("Dostepne porty:");
            for (device, description) in ports {
                println!("  {device}  {description}");
            }
        }
        return 2;
    };
    let source = match SerialSource::open(&port, cfg.serial.baudrate, stdout_log()) {
        Ok(source) => source,
        Err(e) => {
            println!("{e}");
            return 1;
        }
    };
    let duration = args.common.duration.map(Duration::from_secs_f64);
    run_live(cfg, Box::new(source), &args.common, &args.panel, duration)
}

fn run_simulate_command(args: SimulateArgs) -> i32 {
    let extra = vec![
        ("simulator.seed", args.seed.map(|v| json!(v))),
        ("simulator.packets_per_s", args.rate.map(|v| json!(v))),
        ("simulator.speed", args.speed.map(|v| json!(v))),
    ];
    let prepared = (|| -> Result<(Config, SimulatorSource), String> {
        let mut cfg = config_from_args(&args.common, extra).map_err(|e| e.to_string())?;
        if let Some(text) = &args.scenario {
            let scenario = parse_scenario(text)?;
            let value = Value::Array(scenario.iter().map(|(s, state)| json!([s, state])).collect());
            set_path(&mut cfg, "simulator.scenario", value).map_err(|e| e.to_string())?;
        }
        if args.no_extras {
            cfg.simulator.extras = false;
        }
        if args.no_auto_labels {
            cfg.simulator.labels = false;
        }
        let sim = &cfg.simulator;
        let source = SimulatorSource::new(SimulatorParams {
            scenario: sim.scenario.clone(),
            seed: sim.seed as u64,
            packets_per_s: sim.packets_per_s,
            extras: sim.extras,
            labels: sim.labels,
            speed: sim.speed,
            duration_s: args.common.duration,
            start_time: None,
        })?;
        Ok((cfg, source))
    })();
    let (cfg, source) = match prepared {
        Ok(v) => v,
        Err(e) => {
            println!("[BLAD] Konfiguracja: {e}");
            return 2;
        }
    };
    banner("Wi-Fi Sensing - symulator (bez sprzetu)");
    let scenario: Vec<String> = source.scenario.iter().map(|(s, state)| format!("{} s {state}", fmt_g(*s))).collect();
    println!("Scenariusz: {}", scenario.join(", "));
    let sim = &cfg.simulator;
    println!(
        "Tempo: {} pakietow/s, predkosc x{}, ziarno {}",
        fmt_g(sim.packets_per_s),
        fmt_g(sim.speed),
        sim.seed
    );
    // Zrodlo konczy sie samo po --duration sekundach czasu symulacji
    run_live(cfg, Box::new(source), &args.common, &args.panel, None)
}

fn run_torch_command(args: TorchArgs) -> i32 {
    let raw = std::io::stdin().is_terminal();
    // W trybie surowym terminala "\n" nie wraca karetki
    let log: Log = Arc::new(move |msg: &str| {
        if raw {
            print!("\r{msg}\r\n");
            let _ = std::io::stdout().flush();
        } else {
            println!("{msg}");
        }
    });
    let torch = match wifi_panel::torch::PhoneTorch::start(&args.host, args.port, log) {
        Ok(torch) => torch,
        Err(e) => {
            println!("Nie mozna uruchomic serwera na porcie {}: {e}", args.port);
            return 1;
        }
    };
    println!("Serwer latarki dziala na porcie {}.", args.port);
    println!("Telefon przez USB (debugowanie USB wlaczone):");
    println!("  adb reverse tcp:{0} tcp:{0}", args.port);
    println!("  potem http://localhost:{} w Chrome na telefonie i Start", args.port);
    println!("SPACJA = przelacz anybody_here (latarka on/off), q = koniec");
    println!("anybody_here = {}", torch.anybody_here());

    let report = |torch: &wifi_panel::torch::PhoneTorch, eol: &str| {
        let state = if torch.anybody_here() { "ON" } else { "OFF" };
        print!(
            "anybody_here = {} -> latarka {state} (telefony: {}){eol}",
            torch.anybody_here(),
            torch.client_count()
        );
        let _ = std::io::stdout().flush();
    };

    if raw {
        use crossterm::event::{read, Event, KeyCode, KeyEventKind, KeyModifiers};
        if crossterm::terminal::enable_raw_mode().is_ok() {
            loop {
                match read() {
                    Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => match key.code {
                        KeyCode::Char(' ') => {
                            torch.toggle();
                            report(&torch, "\r\n");
                        }
                        KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => break,
                        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                        _ => {}
                    },
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = crossterm::terminal::disable_raw_mode();
        }
    } else {
        // Bez terminala: pusta linia (Enter) = spacja
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match line.trim().chars().next().unwrap_or(' ') {
                ' ' => {
                    torch.toggle();
                    report(&torch, "\n");
                }
                'q' | 'Q' => break,
                _ => {}
            }
        }
    }
    torch.set_anybody_here(false);
    torch.stop();
    println!("\nDo widzenia");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parser_keeps_backend_options() {
        let cli = Cli::try_parse_from([
            "wifi-sensing", "monitor", "--port", "/dev/ttyUSB0", "--http-port", "9000", "--no-browser", "--record", "x",
        ])
        .unwrap();
        let Command::Monitor(args) = cli.command else { panic!() };
        assert_eq!(args.port.as_deref(), Some("/dev/ttyUSB0"));
        assert_eq!(args.panel.http_port, 9000);
        assert!(args.panel.no_browser);
        assert_eq!(args.common.record.as_deref(), Some("x"));

        let cli = Cli::try_parse_from(["wifi-sensing", "simulate", "--speed", "0", "--scenario", "0:pusto,5:ruch"]).unwrap();
        let Command::Simulate(args) = cli.command else { panic!() };
        assert_eq!(args.speed, Some(0.0));
        assert_eq!((args.panel.http_host.as_str(), args.panel.http_port), ("127.0.0.1", 8080));
        assert_eq!(args.panel.torch_port, 8765);

        let cli = Cli::try_parse_from(["wifi-sensing", "simulate", "--record"]).unwrap();
        let Command::Simulate(args) = cli.command else { panic!() };
        assert_eq!(args.common.record.as_deref(), Some("nagranie"));
    }

    #[test]
    fn fmt_g_like_python() {
        assert_eq!(fmt_g(45.0), "45");
        assert_eq!(fmt_g(1.5), "1.5");
        assert_eq!(fmt_g(10.0), "10");
    }
}
