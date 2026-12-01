//! Polecenia linii polecen: evaluate i experiment. Opcje parsuje crate CLI;
//! tu sa zwykle struktury argumentow i wykonanie (wynik = kod wyjscia).
//! Warianty `*_to` pisza do podanego strumienia (testy), zwykle - na stdout.

use std::io::Write;
use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::experiments;
use crate::metrics::{count_trace, merge_counts, summarize, DEFAULT_TOLERANCE_S};
use crate::plots::save_plot;
use crate::replay::{expand_paths, replay_for_evaluation, EvalError};
use crate::report;

/// Opcja -> klucz konfiguracji (nadpisania w evaluate).
pub const EVALUATE_OVERRIDES: [(&str, &str); 4] = [
    ("window", "detectors.presence.window_s"),
    ("margin", "detectors.presence.margin"),
    ("confirmations", "detectors.presence.confirmations"),
    ("percentile", "detectors.presence.percentile"),
];

/// Argumenty polecenia evaluate.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluateArgs {
    /// pliki nagran albo wzorce (np. "nagrania/*.tsv")
    pub recordings: Vec<String>,
    /// uzyj tej kalibracji (JSON) zamiast kalibracji z nagrania
    pub calibration: Option<PathBuf>,
    /// skalibruj na calym innym nagraniu (pustego pokoju)
    pub calib_recording: Option<PathBuf>,
    pub window: Option<f64>,
    pub margin: Option<f64>,
    pub confirmations: Option<i64>,
    pub percentile: Option<f64>,
    /// ile sekund po zmianie etykiety nie oceniac
    pub tolerance: f64,
    pub json: Option<PathBuf>,
    /// wykres <nagranie>_ocena.svg obok kazdego nagrania
    pub plot: bool,
    /// wykresy w tym folderze (wlacza plot)
    pub plot_dir: Option<PathBuf>,
}

impl Default for EvaluateArgs {
    fn default() -> EvaluateArgs {
        EvaluateArgs {
            recordings: Vec::new(),
            calibration: None,
            calib_recording: None,
            window: None,
            margin: None,
            confirmations: None,
            percentile: None,
            tolerance: DEFAULT_TOLERANCE_S,
            json: None,
            plot: false,
            plot_dir: None,
        }
    }
}

impl EvaluateArgs {
    /// Nadpisania konfiguracji z opcji (tylko podane).
    pub fn overrides(&self) -> Vec<(String, Value)> {
        let values = [
            self.window.map(Value::from),
            self.margin.map(Value::from),
            self.confirmations.map(Value::from),
            self.percentile.map(Value::from),
        ];
        EVALUATE_OVERRIDES
            .iter()
            .zip(values)
            .filter_map(|((_, key), v)| v.map(|v| (key.to_string(), v)))
            .collect()
    }
}

/// Argumenty polecenia experiment.
#[derive(Clone, Debug, PartialEq)]
pub struct ExperimentArgs {
    pub recordings: Vec<String>,
    /// "klucz=w1,w2" (mozna powtarzac; sprawdzane sa wszystkie kombinacje)
    pub grid: Vec<String>,
    pub calibration: Option<PathBuf>,
    pub calib_recording: Option<PathBuf>,
    pub tolerance: f64,
    pub out_md: Option<PathBuf>,
    pub out_csv: Option<PathBuf>,
    pub json: Option<PathBuf>,
}

impl Default for ExperimentArgs {
    fn default() -> ExperimentArgs {
        ExperimentArgs {
            recordings: Vec::new(),
            grid: Vec::new(),
            calibration: None,
            calib_recording: None,
            tolerance: DEFAULT_TOLERANCE_S,
            out_md: None,
            out_csv: None,
            json: None,
        }
    }
}

/// Ocena nagran (wydruk na stdout). Zwraca kod wyjscia.
pub fn run_evaluate(args: &EvaluateArgs) -> i32 {
    run_evaluate_to(args, &mut std::io::stdout().lock())
}

/// Jak run_evaluate, ale wydruk do `out`.
pub fn run_evaluate_to(args: &EvaluateArgs, out: &mut dyn Write) -> i32 {
    let paths = expand_paths(&args.recordings);
    if paths.is_empty() {
        let _ = writeln!(out, "Nie znaleziono nagran");
        return 1;
    }
    if args.calibration.is_some() && args.calib_recording.is_some() {
        let _ = writeln!(out, "[BLAD] Podaj tylko jedno: --calibration albo --calib-recording");
        return 2;
    }
    let overrides = args.overrides();
    let mut records = Map::new();
    let mut counts_list = Vec::new();
    for path in &paths {
        let replay = match replay_for_evaluation(
            path,
            &overrides,
            args.calibration.as_deref(),
            args.calib_recording.as_deref(),
        ) {
            Ok(r) => r,
            Err(EvalError::Config(e)) => {
                let _ = writeln!(out, "[BLAD] Konfiguracja: {e}");
                return 2;
            }
            Err(EvalError::Other(e)) => {
                let _ = writeln!(out, "\n[BLAD] {}: {e}", path.display());
                continue;
            }
        };
        let counts = count_trace(&replay.trace, args.tolerance);
        let summary = summarize(&counts);
        let _ = writeln!(out, "{}", report::format_header(&replay).join("\n"));
        let _ = writeln!(out, "{}", report::format_summary("Wyniki", &summary, args.tolerance).join("\n"));
        if args.plot || args.plot_dir.is_some() {
            let folder = match &args.plot_dir {
                Some(dir) => dir.clone(),
                None => path.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
            };
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            match save_plot(&replay, &counts, &folder.join(format!("{stem}_ocena.svg"))) {
                Ok(Some(file)) => {
                    let _ = writeln!(out, "Wykres: {}", file.display());
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = writeln!(out, "[BLAD] Nie udalo sie zapisac wykresu: {e}");
                }
            }
        }
        counts_list.push(counts);
        records.insert(path.display().to_string(), report::recording_record(&replay, &summary));
    }

    let mut total = None;
    if counts_list.len() > 1 {
        let t = summarize(&merge_counts(&counts_list));
        let _ = writeln!(out);
        let title = format!("RAZEM ({} nagran)", counts_list.len());
        let _ = writeln!(out, "{}", report::format_summary(&title, &t, args.tolerance).join("\n"));
        total = Some(t);
    }

    if let Some(json) = &args.json {
        match report::write_json(json, args.tolerance, &records, total.as_ref()) {
            Ok(_) => {
                let _ = writeln!(out, "\nWyniki zapisano w {}", json.display());
            }
            Err(e) => {
                let _ = writeln!(out, "[BLAD] Nie udalo sie zapisac {}: {e}", json.display());
                return 1;
            }
        }
    }
    0
}

/// Przeglad parametrow (wydruk na stdout). Zwraca kod wyjscia.
pub fn run_experiment_command(args: &ExperimentArgs) -> i32 {
    run_experiment_command_to(args, &mut std::io::stdout().lock())
}

/// Jak run_experiment_command, ale wydruk do `out`.
pub fn run_experiment_command_to(args: &ExperimentArgs, out: &mut dyn Write) -> i32 {
    let paths = expand_paths(&args.recordings);
    if paths.is_empty() {
        let _ = writeln!(out, "Nie znaleziono nagran");
        return 1;
    }
    let grid = match experiments::parse_grid(&args.grid) {
        Ok(g) => g,
        Err(e) => {
            let _ = writeln!(out, "[BLAD] {e}");
            return 2;
        }
    };
    let rows = {
        let mut log = |msg: &str| {
            let _ = writeln!(out, "{msg}");
            let _ = out.flush();
        };
        experiments::run_experiment(
            &paths,
            &grid,
            args.tolerance,
            args.calibration.as_deref(),
            args.calib_recording.as_deref(),
            &mut log,
        )
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(out, "[BLAD] {e}");
            return 2;
        }
    };
    let keys: Vec<String> = grid.iter().map(|(k, _)| k.clone()).collect();
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", experiments::format_text(&rows, &keys));
    let results = [
        args.out_md.as_ref().map(|p| ("Markdown", experiments::write_markdown(p, &rows, &keys), p)),
        args.out_csv.as_ref().map(|p| ("CSV", experiments::write_csv(p, &rows, &keys), p)),
        args.json.as_ref().map(|p| ("JSON", experiments::write_json(p, &rows, args.tolerance), p)),
    ];
    let mut code = 0;
    for (title, result, path) in results.into_iter().flatten() {
        match result {
            Ok(file) => {
                let _ = writeln!(out, "{title}: {}", file.display());
            }
            Err(e) => {
                let _ = writeln!(out, "[BLAD] Nie udalo sie zapisac {}: {e}", path.display());
                code = 1;
            }
        }
    }
    code
}
