"""
Metryki skutecznosci detektora obecnosci: porownanie decyzji z etykietami.

Port z dawnego ocena_nagrania.py (ta sama semantyka i te same liczby), ale
dziala na obserwacjach z potoku (events.Trace).

Dwa kroki:
    count_trace(trace, tolerance_s) -> surowe liczniki jednego nagrania
                                       (daja sie sumowac: merge_counts)
    summarize(counts)               -> metryki pochodne (slownik z kluczami
                                       angielskimi, jak w testach regresji)
"""

from __future__ import annotations

import bisect

import numpy as np

from ..model import PRESENCE_STATES, State

STATE_EMPTY = State.EMPTY.value
PRESENCE = tuple(s.value for s in PRESENCE_STATES)
LABELS = (State.EMPTY.value, State.STATIC.value, State.MOTION.value)
MAX_DT_S = 1.0  # przerwy dluzsze niz to nie licza sie do czasu oceny
DEFAULT_TOLERANCE_S = 3.0


def _s(x):
    """Stan/etykieta jako zwykly tekst (State.X i "PUSTO" sa tu tym samym)."""
    return None if x is None else str(x)


def empty_counts():
    return {
        "confusion": {e: {s: 0 for s in LABELS} for e in LABELS},
        "evaluated_s": 0.0, "empty_s": 0.0, "false_alarms": 0,
        "false_alarm_times": [],
        "entries": 0, "missed_entries": 0, "detection_delays": [],
        "exits": 0, "unextinguished_exits": 0, "clearing_delays": [],
        "state_delays": {e: [] for e in LABELS},
        "unreached_states": {e: 0 for e in LABELS},
    }


def count_trace(trace, tolerance_s=DEFAULT_TOLERANCE_S):
    """
    Surowe liczniki dla jednego nagrania.

    Probki tuz po zmianie etykiety (krocej niz `tolerance_s` s) nie sa
    oceniane: detektor potrzebuje chwili (okno + potwierdzenia), a etykieta
    wpisywana reka tez nie jest idealnie w punkt. Przedzialy kalibracji
    (trace.calibration_intervals) sa pomijane w calosci.
    """
    samples = [(t, _s(lab), t_lab, _s(state)) for t, lab, t_lab, state, *_ in trace.samples]
    excluded = list(trace.calibration_intervals)
    changes = [(t, _s(lab)) for t, lab in trace.label_changes]
    change_times = [t for t, _ in changes]

    def is_excluded(t):
        return any(a <= t < b for a, b in excluded)

    def label_at(t):
        i = bisect.bisect_right(change_times, t) - 1
        return changes[i] if i >= 0 else (None, None)

    out = empty_counts()

    # Macierz pomylek i czas oceny
    for i, (t, label, t_label, state) in enumerate(samples):
        if label not in LABELS or state not in LABELS or is_excluded(t):
            continue
        if t_label is not None and t - t_label < tolerance_s:
            continue
        out["confusion"][label][state] += 1
        dt = min(samples[i + 1][0] - t, MAX_DT_S) if i + 1 < len(samples) else 0.0
        out["evaluated_s"] += dt
        if label == STATE_EMPTY:
            out["empty_s"] += dt

    # Falszywe alarmy: przejscie PUSTO -> obecnosc, gdy pokoj byl pusty
    for t, previous, new in trace.transitions:
        if _s(previous) != STATE_EMPTY or _s(new) not in PRESENCE:
            continue
        t_label, label = label_at(t)
        if label != STATE_EMPTY or is_excluded(t):
            continue
        if t_label is not None and t - t_label < tolerance_s:
            continue
        out["false_alarm_times"].append(t)
    out["false_alarms"] = len(out["false_alarm_times"])

    # Opoznienia: dla kazdej zmiany etykiety szukamy pierwszej probki,
    # w ktorej detektor doszedl do wlasciwego stanu (przed kolejna zmiana)
    end = samples[-1][0] if samples else 0.0
    for i in range(1, len(changes)):
        t0, target = changes[i]
        previous = changes[i - 1][1]
        if target not in LABELS or previous not in LABELS or is_excluded(t0):
            continue
        t1 = changes[i + 1][0] if i + 1 < len(changes) else end
        window = [p for p in samples
                  if t0 <= p[0] < t1 and p[3] in LABELS and not is_excluded(p[0])]

        hit = next((p[0] for p in window if p[3] == target), None)
        if hit is None:
            out["unreached_states"][target] += 1
        else:
            out["state_delays"][target].append(hit - t0)

        if previous == STATE_EMPTY and target in PRESENCE:
            out["entries"] += 1
            d = next((p[0] for p in window if p[3] in PRESENCE), None)
            if d is None:
                out["missed_entries"] += 1
            else:
                out["detection_delays"].append(d - t0)
        elif previous in PRESENCE and target == STATE_EMPTY:
            out["exits"] += 1
            d = next((p[0] for p in window if p[3] == STATE_EMPTY), None)
            if d is None:
                out["unextinguished_exits"] += 1
            else:
                out["clearing_delays"].append(d - t0)
    return out


def merge_counts(counts_list):
    """Laczy surowe liczniki z wielu nagran."""
    total = empty_counts()
    for c in counts_list:
        for e in LABELS:
            for s in LABELS:
                total["confusion"][e][s] += c["confusion"][e][s]
            total["state_delays"][e] += c["state_delays"][e]
            total["unreached_states"][e] += c["unreached_states"][e]
        for k in ("evaluated_s", "empty_s", "false_alarms", "entries", "missed_entries",
                  "exits", "unextinguished_exits"):
            total[k] += c[k]
        total["detection_delays"] += c["detection_delays"]
        total["clearing_delays"] += c["clearing_delays"]
        total["false_alarm_times"] += c["false_alarm_times"]
    return total


def delay_stats(values):
    if not values:
        return None
    a = np.array(values)
    return {"n": int(a.size), "median_s": float(np.median(a)),
            "mean_s": float(a.mean()), "max_s": float(a.max())}


def _ratio(a, b):
    return a / b if b else None


def summarize(c):
    """Metryki pochodne z surowych licznikow."""
    m = c["confusion"]
    total = sum(m[e][s] for e in LABELS for s in LABELS)
    correct = sum(m[e][e] for e in LABELS)
    tp = sum(m[e][s] for e in PRESENCE for s in PRESENCE)
    fn = sum(m[e][STATE_EMPTY] for e in PRESENCE)
    fp = sum(m[STATE_EMPTY][s] for s in PRESENCE)
    tn = m[STATE_EMPTY][STATE_EMPTY]
    empty_hours = c["empty_s"] / 3600
    return {
        "samples": total,
        "evaluated_s": c["evaluated_s"],
        "empty_s": c["empty_s"],
        "accuracy_3class": _ratio(correct, total),
        "accuracy_presence": _ratio(tp + tn, total),
        "sensitivity": _ratio(tp, tp + fn),
        "specificity": _ratio(tn, tn + fp),
        "false_alarms": c["false_alarms"],
        "false_alarms_per_hour": _ratio(c["false_alarms"], empty_hours),
        "entries": c["entries"],
        "missed_entries": c["missed_entries"],
        "detection_delay": delay_stats(c["detection_delays"]),
        "exits": c["exits"],
        "unextinguished_exits": c["unextinguished_exits"],
        "clearing_delay": delay_stats(c["clearing_delays"]),
        "delay_to_state": {e: delay_stats(c["state_delays"][e]) for e in LABELS},
        "unreached_states": dict(c["unreached_states"]),
        "confusion": {e: dict(r) for e, r in m.items()},
    }


def evaluate_trace(trace, tolerance_s=DEFAULT_TOLERANCE_S):
    """Skrot: (surowe liczniki, metryki) dla jednego Trace."""
    counts = count_trace(trace, tolerance_s)
    return counts, summarize(counts)
