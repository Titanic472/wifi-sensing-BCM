"""Polecenia linii polecen: evaluate i experiment (rejestrowane w cli.COMMANDS)."""

from __future__ import annotations

import argparse
from pathlib import Path

from ..config import ConfigError
from . import experiments, report
from .metrics import DEFAULT_TOLERANCE_S, count_trace, merge_counts, summarize
from .replay import expand_paths, replay_for_evaluation

# Opcja -> klucz konfiguracji
EVALUATE_OVERRIDES = {
    "window": "detectors.presence.window_s",
    "margin": "detectors.presence.margin",
    "confirmations": "detectors.presence.confirmations",
    "percentile": "detectors.presence.percentile",
}


def add_evaluate_arguments(parser):
    parser.add_argument("recordings", nargs="+", metavar="nagrania",
                        help="Pliki nagran (.tsv), mozna podac wzorzec np. \"nagrania/*.tsv\"")
    cal = parser.add_mutually_exclusive_group()
    cal.add_argument("--calibration", default=None,
                     help="Uzyj tej kalibracji (JSON) zamiast kalibracji z nagrania")
    cal.add_argument("--calib-recording", default=None,
                     help="Skalibruj na calym innym nagraniu (pustego pokoju)")
    parser.add_argument("--window", type=float, default=None, help="Nadpisz dlugosc okna (s)")
    parser.add_argument("--margin", type=float, default=None, help="Nadpisz margines progow")
    parser.add_argument("--confirmations", type=int, default=None,
                        help="Nadpisz liczbe potwierdzen")
    parser.add_argument("--percentile", type=float, default=None,
                        help="Nadpisz percentyl szumu z kalibracji")
    parser.add_argument("--tolerance", type=float, default=DEFAULT_TOLERANCE_S,
                        help="Ile sekund po zmianie etykiety nie oceniac (domyslnie 3)")
    parser.add_argument("--json", default=None, help="Zapisz wyniki do pliku JSON")
    parser.add_argument("--plot", action="store_true",
                        help="Zapisz wykres <nagranie>_ocena.png obok kazdego nagrania")
    parser.add_argument("--plot-dir", default=None, metavar="FOLDER",
                        help="Zapisz wykresy w tym folderze zamiast obok nagran (wlacza --plot)")


def run_evaluate(args):
    paths = expand_paths(args.recordings)
    if not paths:
        print("Nie znaleziono nagran")
        return 1
    overrides = {path: getattr(args, dest) for dest, path in EVALUATE_OVERRIDES.items()}

    records, counts_list = {}, []
    for path in paths:
        try:
            replay = replay_for_evaluation(path, overrides, args.calibration,
                                           args.calib_recording)
        except ConfigError as e:
            print(f"[BLAD] Konfiguracja: {e}")
            return 2
        except (OSError, ValueError) as e:
            print(f"\n[BLAD] {path}: {e}")
            continue
        counts = count_trace(replay.trace, args.tolerance)
        summary = summarize(counts)
        print("\n".join(report.format_header(replay)))
        print("\n".join(report.format_summary("Wyniki", summary, args.tolerance)))
        if args.plot or args.plot_dir:
            from .plots import save_plot
            folder = Path(args.plot_dir) if args.plot_dir else path.parent
            png = save_plot(replay, counts, folder / (path.stem + "_ocena.png"))
            if png:
                print(f"Wykres: {png}")
        counts_list.append(counts)
        records[str(path)] = report.recording_record(replay, summary)

    total = None
    if len(counts_list) > 1:
        total = summarize(merge_counts(counts_list))
        print()
        print("\n".join(report.format_summary(
            f"RAZEM ({len(counts_list)} nagran)", total, args.tolerance)))

    if args.json:
        report.write_json(args.json, args.tolerance, records, total)
        print(f"\nWyniki zapisano w {args.json}")
    return 0


def add_experiment_arguments(parser):
    parser.add_argument("recordings", nargs="+", metavar="nagrania",
                        help="Pliki nagran (.tsv), mozna podac wzorzec np. \"nagrania/*.tsv\"")
    parser.add_argument("--grid", action="append", default=[], metavar="KLUCZ=W1,W2",
                        help="Klucz konfiguracji i wartosci do przetestowania, np. "
                             "detectors.presence.margin=1.5,2,3 (mozna powtarzac; "
                             "sprawdzane sa wszystkie kombinacje)")
    cal = parser.add_mutually_exclusive_group()
    cal.add_argument("--calibration", default=None,
                     help="Kalibracja (JSON) zamiast kalibracji z nagran")
    cal.add_argument("--calib-recording", default=None,
                     help="Skalibruj na calym innym nagraniu (pustego pokoju)")
    parser.add_argument("--tolerance", type=float, default=DEFAULT_TOLERANCE_S,
                        help="Ile sekund po zmianie etykiety nie oceniac (domyslnie 3)")
    parser.add_argument("--out-md", default=None, help="Zapisz tabele jako Markdown")
    parser.add_argument("--out-csv", default=None, help="Zapisz tabele jako CSV")
    parser.add_argument("--json", default=None, help="Zapisz pelne wyniki do pliku JSON")


def run_experiment_command(args):
    paths = expand_paths(args.recordings)
    if not paths:
        print("Nie znaleziono nagran")
        return 1
    try:
        grid = experiments.parse_grid(args.grid)
        rows = experiments.run_experiment(
            paths, grid, args.tolerance, args.calibration, args.calib_recording,
            log=lambda msg: print(msg, flush=True))
    except (ConfigError, ValueError, OSError) as e:
        print(f"[BLAD] {e}")
        return 2
    keys = [k for k, _ in grid]
    print()
    print(experiments.format_text(rows, keys))
    if args.out_md:
        print(f"Markdown: {experiments.write_markdown(args.out_md, rows, keys)}")
    if args.out_csv:
        print(f"CSV: {experiments.write_csv(args.out_csv, rows, keys)}")
    if args.json:
        print(f"JSON: {experiments.write_json(args.json, rows, args.tolerance)}")
    return 0


def register_evaluate(subparsers):
    p = subparsers.add_parser(
        "evaluate", help="Ocena wykrywania na nagraniach (dokladnosc, falszywe alarmy, opoznienia)",
        description="Odtwarza nagrania przez potok i porownuje decyzje detektora z etykietami.")
    add_evaluate_arguments(p)
    p.set_defaults(func=run_evaluate)
    return p


def register_experiment(subparsers):
    p = subparsers.add_parser(
        "experiment", help="Przeglad parametrow na nagraniach (tabela do README)",
        description="Odtwarza nagrania dla kazdej kombinacji wartosci z --grid i zbiera "
                    "metryki w jednej tabeli.")
    add_experiment_arguments(p)
    p.set_defaults(func=run_experiment_command)
    return p


def evaluate_main(argv=None, prog=None):
    """Samo polecenie evaluate (dla nakladki ocena_nagrania.py)."""
    from ..cli import force_utf8
    force_utf8()
    parser = argparse.ArgumentParser(
        prog=prog, description="Ocena wykrywania obecnosci na nagraniach z analiza_danych.py "
                               "--record (to samo co: python -m wifi_sensing evaluate)")
    add_evaluate_arguments(parser)
    return run_evaluate(parser.parse_args(argv))
