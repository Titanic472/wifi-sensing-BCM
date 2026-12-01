"""Testy detektora naglej zmiany (fall) na syntetycznych ramkach."""

import json

import numpy as np
import pytest

from wifi_sensing.app import build_pipeline
from wifi_sensing.config import load_config, set_path
from wifi_sensing.detectors import build_detector as _build
from wifi_sensing.events import AlarmSink, JsonEventSink
from wifi_sensing.model import Frame

RATE = 10.0


def build_detector(name, **params):
    return _build(name, params)


def frame(t, level, source="test"):
    """Ramka, w ktorej kazda z 52 podnosnych ma amplitude `level` (+ 12 zer)."""
    v = np.zeros(128)
    v[12:116:2] = level   # jedna wspolrzedna w parze: amplituda = level
    return Frame(1000.0 + t, source, int(t * 1000), v, np.ones(64))


def run(det, levels, start=0.0):
    events = []
    for i, level in enumerate(levels):
        events += det.process(frame(start + i / RATE, level))
    return events


def noisy(n, base=30.0, agc=0.1, seed=0):
    return list(base * np.random.default_rng(seed).uniform(1 - agc, 1 + agc, n))


def test_sudden_jump_gives_one_event_and_cooldown_blocks_flood():
    det = build_detector("fall")
    levels = noisy(100) + [60.0] * 80      # skok trwa 8 s (dluzej niz cooldown 5 s)
    events = run(det, levels)
    assert len(events) == 1
    e = events[0]
    assert e.sender == "fall" and e.kind == "fall"
    assert e.data["deviation"] > e.data["threshold"]
    assert abs(e.data["baseline"] - 30.0) < 3
    assert e.time == pytest.approx(1000.0 + 10.1, abs=0.3)   # 2. pakiet po skoku


def test_second_event_only_after_deviation_ends_and_cooldown():
    det = build_detector("fall", cooldown_s=3.0, max_freeze_s=100.0)
    levels = noisy(100) + [60.0] * 5 + noisy(100, seed=1) + [60.0] * 5
    assert len(run(det, levels)) == 2


def test_baseline_does_not_absorb_deviation():
    det = build_detector("fall", max_freeze_s=100.0)
    run(det, noisy(100) + [60.0] * 60)
    assert det.snapshot()["baseline"] == pytest.approx(30.0, abs=3.0)
    assert det.snapshot()["frozen"]


def test_new_steady_level_is_relearned_after_max_freeze():
    det = build_detector("fall", max_freeze_s=5.0, cooldown_s=2.0)
    events = run(det, noisy(100) + [60.0] * 200)
    assert len(events) == 1
    assert det.snapshot()["baseline"] == pytest.approx(60.0, abs=3.0)


def test_steady_signal_with_agc_noise_is_silent_in_relative_mode():
    det = build_detector("fall")
    assert run(det, noisy(3000, base=40.0, agc=0.15, seed=3)) == []


def test_absolute_mode_uses_fixed_threshold():
    det = build_detector("fall", mode="absolute", threshold=3.0)
    events = run(det, [20.0] * 50 + [24.0] * 5)
    assert len(events) == 1 and events[0].data["threshold"] == 3.0


def test_feature_uses_raw_values_not_filtered_amplitudes():
    # amplitudes (po filtrach) stale 1, a surowy sygnal skacze: detektor ma to zobaczyc
    det = build_detector("fall")
    assert len(run(det, [30.0] * 60 + [90.0] * 5)) == 1


def test_bad_mode_rejected():
    with pytest.raises(ValueError):
        build_detector("fall", mode="x")


# ---------------------------------------------------------------- potok

def fall_cfg(**over):
    cfg = load_config()
    cfg.detectors.enabled = ["presence", "fall"]
    for k, v in over.items():
        set_path(cfg, "detectors.fall." + k, v)
    return cfg


def test_disabled_by_default():
    cfg = load_config()
    assert cfg.detectors.enabled == ["presence"]
    p = build_pipeline(cfg)
    assert p.detector("fall") is None


def test_default_toml_matches_dataclass_params():
    from wifi_sensing.config import Config
    assert load_config().detectors.params["fall"] == Config().detectors.params["fall"]
    assert _build("fall", load_config().component_params("detectors", "fall")).params()


def test_runs_without_calibration_and_is_paused_during_calibration():
    p = build_pipeline(fall_cfg())
    events = []
    p.bus.subscribe(events.append, kinds=["fall"])
    assert not p.calibrated
    for i in range(100):
        p._handle_frame(frame(i / RATE, 30.0 * (1 + 0.05 * (i % 3))))
    p._handle_frame(frame(10.0, 90.0))
    p._handle_frame(frame(10.1, 90.0))
    assert len(events) == 1                      # bez kalibracji, bez zatrzymania
    p._start_calibration(1000.0 + 11.0)
    for i in range(50):                          # w czasie kalibracji cisza
        p._handle_frame(frame(11.0 + i / RATE, 30.0 if i % 2 else 90.0))
    assert len(events) == 1


def test_calibration_skips_fall_and_file_has_no_fall_section():
    p = build_pipeline(fall_cfg())
    assert [d.name for d in p._calibrated_detectors()] == ["presence"]
    from wifi_sensing.simulator import SyntheticCSI
    gen = SyntheticCSI([(0, "PUSTO")], seed=1)
    frames = [Frame(1000.0 + i / RATE, "s", i, np.array(gen.values(i / RATE)),
                    np.array(gen.amplitudes(i / RATE))) for i in range(400)]
    cal = p.calibrate_on(frames, 1000.0, 1040.0)
    assert list(cal["detectors"]) == ["presence"]
    p.apply_calibration(cal)


def test_event_reaches_json_sink_and_alarm(tmp_path):
    p = build_pipeline(fall_cfg())
    logs = []
    p.bus.subscribe(AlarmSink(logs.append))
    p.bus.subscribe(JsonEventSink(tmp_path, p, logs.append))
    for i in range(100):
        p._handle_frame(frame(i / RATE, 30.0))
    for i in range(30):
        p._handle_frame(frame(10.0 + i / RATE, 90.0))
    assert sum("Mozliwy upadek" in m for m in logs) == 1
    files = list(tmp_path.glob("event_fall_*.json"))
    assert len(files) == 1
    rec = json.loads(files[0].read_text(encoding="utf-8"))
    assert rec["event_type"] == "fall" and rec["deviation"] > rec["threshold"]
    assert len(rec["data"]) == 10
