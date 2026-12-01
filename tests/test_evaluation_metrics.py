"""Metryki oceny na recznie zrobionych przebiegach (Trace bez potoku)."""

import pytest

from wifi_sensing.evaluation.metrics import count_trace, merge_counts, summarize
from wifi_sensing.events import Trace

E, S, M = "PUSTO", "OBECNOSC_BEZ_RUCHU", "OBECNOSC_RUCH"


def make_trace(label_changes, states, rate=1.0, end=None, transitions=None, excluded=()):
    """
    states: [(od_czasu, stan)] - stan detektora od tej chwili; probka co 1/rate s.
    Etykieta w probce wynika z label_changes, a czas_zmiany_etykiety z ostatniej zmiany.
    """
    tr = Trace()
    tr.label_changes = list(label_changes)
    tr.calibration_intervals = list(excluded)
    end = end if end is not None else max(t for t, _ in states) + 10
    n = int(end * rate)
    for i in range(n):
        t = i / rate
        lab = t_lab = None
        for tc, l in tr.label_changes:
            if tc <= t:
                lab, t_lab = l, tc
        state = None
        for ts, s in states:
            if ts <= t:
                state = s
        tr.samples.append((t, lab, t_lab, state, 0.0, 0.0))
    if transitions is None:
        transitions, prev = [], None
        for ts, s in states:
            if prev is not None and s != prev:
                transitions.append((ts, prev, s))
            prev = s
    tr.transitions = transitions
    return tr


def test_perfect_run_with_delays():
    tr = make_trace([(0, E), (20, M), (40, E)],
                    [(0, E), (21, M), (43, E)], end=60)
    c = count_trace(tr, tolerance_s=3.0)
    s = summarize(c)
    assert s["entries"] == 1 and s["missed_entries"] == 0
    assert s["detection_delay"]["median_s"] == pytest.approx(1.0)
    assert s["exits"] == 1 and s["clearing_delay"]["median_s"] == pytest.approx(3.0)
    assert s["false_alarms"] == 0
    # w tolerancji (3 s po zmianie etykiety) nie oceniamy, wiec bledne probki nie licza sie
    assert s["accuracy_3class"] == 1.0
    assert s["confusion"][E][E] > 0 and s["confusion"][M][M] > 0


def test_false_alarm_counted_only_when_room_empty_and_outside_tolerance():
    tr = make_trace([(0, E), (30, M)],
                    [(0, E), (10, M), (12, E), (31, M)],
                    transitions=[(10, E, M), (12, M, E), (31, E, M)], end=50)
    c = count_trace(tr, 3.0)
    assert c["false_alarms"] == 1
    assert c["false_alarm_times"] == [10]
    s = summarize(c)
    assert s["false_alarms_per_hour"] == pytest.approx(1 / (c["empty_s"] / 3600))
    assert s["specificity"] < 1.0


def test_false_alarm_inside_tolerance_ignored():
    # etykieta PUSTO ustawiona w t=10, "alarm" w t=11: to jeszcze reakcja na poprzedni stan
    tr = make_trace([(0, M), (10, E)], [(0, M), (5, E), (11, M)],
                    transitions=[(5, M, E), (11, E, M)], end=40)
    assert count_trace(tr, 3.0)["false_alarms"] == 0
    assert count_trace(tr, 0.5)["false_alarms"] == 1


def test_missed_entry_and_unreached_state():
    tr = make_trace([(0, E), (20, M), (40, E)], [(0, E)], end=60)
    c = count_trace(tr, 3.0)
    assert c["entries"] == 1 and c["missed_entries"] == 1
    assert c["detection_delays"] == []
    assert c["unreached_states"][M] == 1
    s = summarize(c)
    assert s["detection_delay"] is None
    assert s["sensitivity"] == 0.0


def test_excluded_interval_dropped_from_everything():
    # w przedziale kalibracji detektor "myli sie" i ma falszywy alarm
    tr = make_trace([(0, E)], [(0, E), (10, M), (20, E)],
                    transitions=[(10, E, M), (20, M, E)], end=40, excluded=[(5, 25)])
    c = count_trace(tr, 3.0)
    assert c["false_alarms"] == 0
    assert c["confusion"][E][M] == 0
    assert c["evaluated_s"] < 40 - 20 + 1


def test_no_labels_means_nothing_to_evaluate():
    tr = make_trace([], [(0, E)], end=20)
    s = summarize(count_trace(tr))
    assert s["samples"] == 0 and s["accuracy_3class"] is None and s["false_alarms_per_hour"] is None


def test_merge_counts_sums_and_pools_delays():
    a = count_trace(make_trace([(0, E), (20, M)], [(0, E), (22, M)], end=40), 3.0)
    b = count_trace(make_trace([(0, E), (20, M)], [(0, E), (24, M)], end=40), 3.0)
    t = merge_counts([a, b])
    assert t["entries"] == 2
    assert sorted(t["detection_delays"]) == pytest.approx([2.0, 4.0])
    assert t["evaluated_s"] == pytest.approx(a["evaluated_s"] + b["evaluated_s"])
    s = summarize(t)
    assert s["detection_delay"]["n"] == 2
    assert s["detection_delay"]["median_s"] == pytest.approx(3.0)
    assert s["samples"] == summarize(a)["samples"] + summarize(b)["samples"]


def test_enum_states_are_equivalent_to_strings():
    from wifi_sensing.model import State
    tr = make_trace([(0, E)], [(0, State.EMPTY)], end=10)
    assert summarize(count_trace(tr))["confusion"][E][E] > 0
