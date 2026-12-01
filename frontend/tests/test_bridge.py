"""Testy mostu potok -> przegladarka (bez serwera i bez okna)."""

import base64
import json
from pathlib import Path
from types import SimpleNamespace

import numpy as np

from frontend.bridge import Bridge, describe_event, encode_amplitudes
from frontend.server import encode
from wifi_sensing.model import Event
from wifi_sensing.pipeline import Snapshot


class FakePipeline:
    def __init__(self, snapshot=None, now=0.0):
        self.snapshot = snapshot
        self.now = now

    def clock(self):
        return self.now


def snapshot(**kw):
    base = dict(time=0.0, label=None, recording=False, calibrated=True, calibration_run=None,
                detectors={"presence": {"state": "PUSTO", "motion_score": 0.2,
                                        "deviation_score": 0.3}},
                recent_amplitudes=(), n_frames=1, last_rssi=-50)
    base.update(kw)
    return Snapshot(**base)


def observation(t, motion=0.5, deviation=0.4, state="PUSTO", accepted=True, n=8):
    frame = SimpleNamespace(time=t, amplitudes=np.arange(n, dtype=float) * 10.0)
    return SimpleNamespace(frame=frame, accepted=accepted, label=None, calibrating=False,
                           detectors={"presence": {"state": state, "motion_score": motion,
                                                   "deviation_score": deviation}})


def test_updates_are_incremental_without_gaps_or_duplicates():
    bridge = Bridge(FakePipeline(snapshot()))
    for i in range(5):
        bridge.observe(observation(100.0 + i * 0.1))
    first = bridge.next_update()
    assert [f[0] for f in first["frames"]] == [1, 2, 3, 4, 5]
    assert "status" in first

    assert bridge.next_update() is None  # nic nowego

    for i in range(5, 8):
        bridge.observe(observation(100.0 + i * 0.1))
    second = bridge.next_update()
    assert [f[0] for f in second["frames"]] == [6, 7, 8]
    assert "status" not in second  # status bez zmian


def test_frame_encoding():
    bridge = Bridge(FakePipeline(snapshot()))
    bridge.observe(observation(5.0, motion=1.23456, deviation=float("nan"), state="OBECNOSC_RUCH"))
    bridge.observe(observation(5.1, accepted=False))
    rows = bridge.next_update()["frames"]
    seq, t, motion, deviation, state, amps = rows[0]
    assert (seq, t, motion, deviation, state) == (1, 5.0, 1.235, None, 1)
    assert list(base64.b64decode(amps)) == [0, 10, 20, 30, 40, 50, 60, 70]
    # Ramka odrzucona przez filtry nie ma wynikow detektora
    assert rows[1][2] is None and rows[1][3] is None


def test_amplitudes_clipped_to_uint8():
    raw = base64.b64decode(encode_amplitudes([-3.0, 0.4, 0.6, 181.2, 999.0, float("nan")]))
    assert list(raw) == [0, 0, 1, 181, 255, 0]
    assert encode_amplitudes([]) == ""


def test_init_contains_only_recent_window():
    bridge = Bridge(FakePipeline(snapshot()), window_s=30.0)
    for i in range(100):
        bridge.observe(observation(1000.0 + i))  # 1 ramka/s przez 100 s
    init = bridge.init_message()
    times = [f[1] for f in init["frames"]]
    assert times[0] == 1069.0 and times[-1] == 1099.0
    assert init["type"] == "init"
    assert init["config"]["states"] == {"0": "PUSTO", "1": "OBECNOSC_RUCH", "2": "OBECNOSC_BEZ_RUCHU"}
    json.loads(encode(init))  # poprawny JSON


def test_events_go_to_log_with_levels():
    bridge = Bridge(FakePipeline(snapshot()))
    bridge.on_event(Event(10.0, "presence", "state_change", {
        "previous": "PUSTO", "state": "OBECNOSC_RUCH", "motion_score": 3.0,
        "deviation_score": 0.5, "window": 10}))
    bridge.on_event(Event(11.0, "pipeline", "serial_lag", {"lag_s": 1.7, "active": True}))
    bridge.on_event(Event(12.0, "recording", "recorded_mark", {"name": "x"}))  # pomijane
    events = bridge.next_update()["events"]
    assert [(e["seq"], e["level"]) for e in events] == [(1, "alarm"), (2, "warn")]
    assert "Pusto → Ruch" in events[0]["text"]
    assert bridge.status()["lag_s"] == 1.7


def test_unusual_event_data_is_serializable():
    calibration = {"context": {"n_frames": 300, "rate": np.float64(10.0)},
                   "profile": np.zeros(64)}
    event = Event(1.0, "pipeline", "calibration_finished",
                  {"calibration": calibration, "summary": {}, "file": Path("kalibracje/x.json")})
    level, text = describe_event(event)
    assert level == "ok" and "300 pakietów" in text and "x.json" in text
    bridge = Bridge(FakePipeline(snapshot()))
    bridge.on_event(event)
    json.loads(encode(bridge.next_update()))


def test_status_calibration_progress_uses_backend_clock():
    snap = snapshot(calibrated=False, calibration_run=(100.0, 110.0, 140.0))
    pipeline = FakePipeline(snap, now=105.0)
    bridge = Bridge(pipeline)
    assert bridge.status()["calibration"] == {"phase": "czekam", "remaining": 5, "progress": 0.5}
    pipeline.now = 125.0
    assert bridge.status()["calibration"] == {"phase": "zbieram", "remaining": 15, "progress": 0.5}
    pipeline.now = 150.0
    assert bridge.status()["calibration"]["progress"] == 1.0


def test_status_without_snapshot():
    status = Bridge(FakePipeline(None)).status()
    assert status["has_data"] is False and status["calibrated"] is False
    assert status["calibration"] is None and status["n_frames"] == 0
