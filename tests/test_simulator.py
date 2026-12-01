"""Testy symulatora: stabilnosc dla danego seeda i zrodlo SimulatorSource."""

import hashlib
import time
from pathlib import Path

import pytest

from wifi_sensing.formats import read_recording
from wifi_sensing.simulator import (
    EMPTY,
    MOTION,
    STATIC,
    SyntheticCSI,
    SyntheticLineStream,
    parse_scenario,
)
from wifi_sensing.sources import SimulatorSource

DATA = Path(__file__).parent / "data"


def fingerprint(segments, seed, rate, extras, duration):
    gen = SyntheticCSI(segments, seed=seed, packets_per_s=rate)
    h = hashlib.sha256()
    n = 0
    for t, line in SyntheticLineStream(gen, extras=extras, seed=seed).iter_lines(duration):
        h.update(("%r|%s\n" % (t, line)).encode())
        n += 1
    return n, h.hexdigest()


def test_same_output_as_before_the_move():
    # Odciski policzone na tests/synthetic.py z fazy 0 (przed przeniesieniem do pakietu)
    assert fingerprint([(0, EMPTY), (5, MOTION), (10, STATIC), (15, EMPTY)], 7, 10.0, True, 30) == (
        321, "a89558debc18f13fd3cb7fd45506bb99fc40fe1bf044d30d12c53bec1ad2fd94")
    assert fingerprint([(0, EMPTY), (3, MOTION)], 3, 20.0, False, 10) == (
        200, "47d54859622e10b8ebf531d8efa88e4394ed5cca73208d7efbc2b8b85ce21cb7")


@pytest.mark.parametrize("name, segments, seed, extras", [
    ("empty", [(0, EMPTY)], 11, False),
    ("enter_exit", [(0, EMPTY), (28, MOTION), (42, STATIC), (58, MOTION), (70, EMPTY)], 22, True),
])
def test_golden_raw_lines_come_from_generator(name, segments, seed, extras):
    _, entries = read_recording(DATA / f"{name}.tsv")
    raw = [e.payload for e in entries if e.kind == "RAW"]
    stream = SyntheticLineStream(SyntheticCSI(segments, seed=seed), extras=extras, seed=seed)
    assert [stream.next_line() for _ in raw] == raw


def test_re_export_from_tests_package():
    import synthetic
    assert synthetic.SyntheticCSI is SyntheticCSI


def test_source_unpaced_is_deterministic():
    scenario = [(0, EMPTY), (2, MOTION), (3.5, EMPTY)]

    def run():
        src = SimulatorSource(scenario, seed=5, packets_per_s=10, speed=0, duration_s=5,
                              start_time=1000.0)
        return list(src), src

    a, src = run()
    b, _ = run()
    assert a == b
    labels = [(e.time, e.payload) for e in a if e.kind == "LABEL"]
    assert labels == [(1000.0, EMPTY), (1002.0, MOTION), (1003.5, EMPTY)]
    raw = [e for e in a if e.kind == "RAW"]
    assert raw[1].time == 1000.0 and raw[1].payload.startswith("CSI,0,")
    assert sum(e.payload.startswith("CSI,") for e in raw) == 50 + 1  # +1 urwana w pol pary
    assert src.clock() == a[-1].time


def test_source_paced_and_close():
    src = SimulatorSource([(0, EMPTY)], seed=1, packets_per_s=10, extras=False,
                          labels=False, speed=20)
    start = time.monotonic()
    got = []
    for entry in src:
        got.append(entry)
        if len(got) == 20:
            src.close()
    elapsed = time.monotonic() - start
    assert len(got) == 20 and 0.09 <= elapsed < 1.5   # 1.9 s symulacji przy x20 = 0.095 s
    assert got[-1].time - got[0].time == pytest.approx(1.9, abs=1e-6)


def test_parse_scenario():
    assert parse_scenario("0:pusto, 45:1,60:bez_ruchu,85:PUSTO") == [
        (0.0, EMPTY), (45.0, MOTION), (60.0, STATIC), (85.0, EMPTY)]
    with pytest.raises(ValueError):
        parse_scenario("0:spacer")
    with pytest.raises(ValueError):
        parse_scenario("abc")
