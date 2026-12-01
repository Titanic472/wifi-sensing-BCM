"""Raport z oceny: wydruk po polsku w konsoli oraz eksport do JSON."""

from __future__ import annotations

import json
from pathlib import Path

from ..pipeline import LAG_WARNING_S
from .metrics import LABELS


def _pct(x):
    return "brak danych" if x is None else f"{100 * x:.1f}%"


def _delay(s):
    return "-" if s is None else f"mediana {s['median_s']:.1f} s, max {s['max_s']:.1f} s"


def format_summary(title, p, tolerance_s):
    """Wyniki jednego nagrania albo sumy jako lista linii tekstu."""
    lines = [f"--- {title}",
             f"Oceniony czas: {p['evaluated_s']:.0f} s "
             f"(w tym pusty pokoj {p['empty_s']:.0f} s), "
             f"pomijane {tolerance_s:.1f} s po kazdej zmianie etykiety"]
    if p["samples"] == 0:
        lines.append("Brak probek do oceny (brak etykiet albo cale nagranie to kalibracja)")
        return lines
    lines.append(f"Dokladnosc (3 klasy):        {_pct(p['accuracy_3class'])}")
    lines.append(f"Obecnosc tak/nie: dokladnosc {_pct(p['accuracy_presence'])}, "
                 f"czulosc {_pct(p['sensitivity'])}, "
                 f"specyficznosc {_pct(p['specificity'])}")
    per_hour = p["false_alarms_per_hour"]
    lines.append(f"Falszywe alarmy:             {p['false_alarms']}"
                 + ("" if per_hour is None else f" ({per_hour:.1f} na godzine pustego pokoju)"))
    lines.append(f"Wejscia wykryte:             {p['entries'] - p['missed_entries']}/{p['entries']}"
                 f" ({_delay(p['detection_delay'])})")
    lines.append(f"Wyjscia wygaszone:           {p['exits'] - p['unextinguished_exits']}/{p['exits']}"
                 f" ({_delay(p['clearing_delay'])})")
    for e in LABELS:
        s = p["delay_to_state"][e]
        reached = 0 if s is None else s["n"]
        total = reached + p["unreached_states"][e]
        if total:
            lines.append(f"Czas dojscia do {e:<19} {reached}/{total} ({_delay(s)})")
    m = p["confusion"]
    lines.append("Macierz pomylek (wiersz = prawda, kolumna = detektor, liczba probek):")
    lines.append(" " * 20 + "".join(f"{s:>20}" for s in LABELS))
    for e in LABELS:
        lines.append(f"{e:<20}" + "".join(f"{m[e][s]:>20}" for s in LABELS))
    return lines


def format_header(replay):
    """Naglowek nagrania: parametry, kalibracja, zgodnosc z przebiegiem na zywo."""
    lines = [f"\n=== {replay.path}"]
    if replay.description:
        lines.append(f"Opis: {replay.description}")
    params = replay.config.component_params("detectors", "presence")
    lines.append(f"Parametry: okno {params.get('window_s')} s, margines {params.get('margin')}, "
                 f"percentyl {params.get('percentile')}, "
                 f"potwierdzenia {params.get('confirmations')}"
                 + (" (NADPISANE)" if replay.overridden else " (jak na zywo)"))
    presence = ((replay.calibration or {}).get("detectors") or {}).get("presence")
    if presence:
        lines.append(f"Kalibracja: {presence['packets_per_s']:.1f} pakietow/s, "
                     f"okno {presence['window']} pakietow, "
                     f"progi: ruch {presence['motion_threshold']:.4f}, "
                     f"odchylenie {presence['deviation_threshold']:.3f}")
    for reason in replay.trace.calibration_errors:
        lines.append(f"[BLAD KALIBRACJI] {reason}")
    if replay.max_lag_s > LAG_WARNING_S:
        lines.append(f"[UWAGA] Opoznienie odbioru do {replay.max_lag_s:.1f} s: program nie "
                     f"nadazal za odbiornikiem, wiec czasy etykiet i decyzji sa przesuniete "
                     f"wzgledem tego, co dzialo sie w pokoju")
    if not replay.trace.label_changes:
        lines.append("[UWAGA] Nagranie nie ma etykiet - nie da sie policzyc skutecznosci")
    consistent = replay.live_consistent
    if consistent is not None:
        lines.append(f"Zgodnosc z przebiegiem na zywo: {'TAK' if consistent else 'NIE'} "
                     f"({len(replay.trace.transitions)} zmian stanu w odtworzeniu, "
                     f"{len(replay.trace.live_transitions)} na zywo)")
    return lines


def recording_record(replay, summary):
    """Wpis jednego nagrania w pliku JSON."""
    return {
        "description": replay.description,
        "params": replay.config.component_params("detectors", "presence"),
        "params_overridden": replay.overridden,
        "live_consistent": replay.live_consistent,
        "max_lag_s": replay.max_lag_s,
        "results": summary,
    }


def write_json(path, tolerance_s, recordings, total):
    """Zapisuje {"tolerance_s", "recordings": {sciezka: wpis}, "total"}."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump({"tolerance_s": tolerance_s, "recordings": recordings, "total": total},
                  f, indent=2, ensure_ascii=False)
    return path
