"""
Przeglad parametrow (grid search) do porownan R&D: kazda kombinacja wartosci
jest odtwarzana na kazdym nagraniu, a wyniki sa sumowane po nagraniach.

    python -m wifi_sensing experiment "nagrania/*.tsv" \
        --grid detectors.presence.margin=1.5,2,3 --grid detectors.presence.window_s=1,2
"""

from __future__ import annotations

import csv
import itertools
import json
from pathlib import Path

from .metrics import DEFAULT_TOLERANCE_S, count_trace, merge_counts, summarize
from .replay import replay_for_evaluation

COLUMNS = [
    ("accuracy_3class", "Dokladnosc 3 klasy"),
    ("accuracy_presence", "Dokladnosc obecnosc"),
    ("sensitivity", "Czulosc"),
    ("specificity", "Specyficznosc"),
    ("false_alarms", "Falszywe alarmy"),
    ("false_alarms_per_hour", "FA / h"),
    ("missed_entries", "Pominiete wejscia"),
    ("median_detection_delay_s", "Mediana opoznienia wykrycia (s)"),
]


def parse_value(text):
    """Tekst z linii polecen -> bool, int, float albo str."""
    low = text.strip().lower()
    if low in ("true", "false"):
        return low == "true"
    for cast in (int, float):
        try:
            return cast(text)
        except ValueError:
            pass
    return text.strip()


def parse_grid(specs):
    """["a.b.c=1,2", ...] -> [("a.b.c", [1, 2]), ...] (kolejnosc zachowana)."""
    grid = []
    for spec in specs:
        path, sep, values = spec.partition("=")
        path = path.strip()
        items = [v for v in values.split(",") if v.strip() != ""]
        if not sep or not path or not items:
            raise ValueError(f"zly format --grid {spec!r}: oczekiwano klucz=wartosc1,wartosc2")
        if any(path == p for p, _ in grid):
            raise ValueError(f"klucz {path} podany w --grid wiecej niz raz")
        grid.append((path, [parse_value(v) for v in items]))
    return grid


def run_experiment(recordings, grid, tolerance_s=DEFAULT_TOLERANCE_S, calibration=None,
                   calib_recording=None, log=None):
    """
    Args:
        recordings: lista sciezek do nagran
        grid: [(klucz_konfiguracji, [wartosci]), ...]; pusta lista = jedna
              kombinacja bez zmian (punkt odniesienia)

    Returns:
        lista wierszy {"params": {klucz: wartosc}, "summary": metryki sumaryczne,
        "median_detection_delay_s": ..., "recordings": ile nagran sie udalo}

    Raises:
        ConfigError dla nieznanego klucza (sprawdzane przed zaczeciem pracy)
    """
    log = log or (lambda msg: None)
    keys = [k for k, _ in grid]
    combos = [dict(zip(keys, values)) for values in itertools.product(*[v for _, v in grid])]
    if not recordings:
        raise ValueError("brak nagran")
    # Nieznane klucze maja zawiesc od razu, a nie po pierwszym odtworzeniu
    replay_for_evaluation(recordings[0], overrides=combos[0],
                          calibration=calibration, calib_recording=calib_recording)

    rows = []
    for i, overrides in enumerate(combos, 1):
        counts, used = [], 0
        for path in recordings:
            try:
                replay = replay_for_evaluation(path, overrides=overrides, calibration=calibration,
                                               calib_recording=calib_recording)
            except (OSError, ValueError) as e:
                log(f"[BLAD] {path}: {e}")
                continue
            counts.append(count_trace(replay.trace, tolerance_s))
            used += 1
        summary = summarize(merge_counts(counts))
        delay = summary["detection_delay"]
        rows.append({"params": overrides, "summary": summary, "recordings": used,
                     "median_detection_delay_s": None if delay is None else delay["median_s"]})
        log(f"[{i}/{len(combos)}] {overrides or 'bez zmian'}")
    return rows


# ---------------------------------------------------------------- formaty

def _cell(key, row):
    s = row["summary"]
    if key == "median_detection_delay_s":
        v = row[key]
    else:
        v = s[key]
    if v is None:
        return "-"
    if key.startswith(("accuracy", "sensitivity", "specificity")):
        return f"{100 * v:.1f}%"
    if key == "false_alarms_per_hour":
        return f"{v:.1f}"
    if key == "median_detection_delay_s":
        return f"{v:.2f}"
    return str(v)


def table_rows(rows, grid_keys):
    """(naglowki, wiersze tekstu) wspolne dla konsoli i Markdown."""
    headers = [*grid_keys, *[title for _, title in COLUMNS]]
    body = []
    for row in rows:
        body.append([str(row["params"][k]) for k in grid_keys]
                    + [_cell(key, row) for key, _ in COLUMNS])
    return headers, body


def format_text(rows, grid_keys):
    headers, body = table_rows(rows, grid_keys)
    widths = [max(len(h), *(len(r[i]) for r in body)) for i, h in enumerate(headers)]
    line = lambda cells: "  ".join(c.rjust(w) for c, w in zip(cells, widths))  # noqa: E731
    return "\n".join([line(headers), line(["-" * w for w in widths]), *[line(r) for r in body]])


def format_markdown(rows, grid_keys):
    headers, body = table_rows(rows, grid_keys)
    out = ["| " + " | ".join(headers) + " |",
           "|" + "|".join("---" for _ in headers) + "|"]
    out += ["| " + " | ".join(r) + " |" for r in body]
    return "\n".join(out) + "\n"


def write_markdown(path, rows, grid_keys):
    return _write(path, format_markdown(rows, grid_keys))


def write_csv(path, rows, grid_keys):
    """Surowe liczby (bez formatowania procentow), jedna linia na kombinacje."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    keys = [k for k, _ in COLUMNS]
    with open(path, "w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow([*grid_keys, *keys])
        for row in rows:
            cells = [row["params"][k] for k in grid_keys]
            for key in keys:
                v = row[key] if key == "median_detection_delay_s" else row["summary"][key]
                cells.append("" if v is None else v)
            w.writerow(cells)
    return path


def write_json(path, rows, tolerance_s):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump({"tolerance_s": tolerance_s, "rows": rows}, f, indent=2, ensure_ascii=False)
    return path


def _write(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path
