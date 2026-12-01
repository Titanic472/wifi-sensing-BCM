"""Testy szyny zdarzen i odbiorcow (pliki w katalogu tymczasowym)."""

import json
from collections import deque
from types import SimpleNamespace

import numpy as np
import pytest

from wifi_sensing import formats
from wifi_sensing.events import (
    AlarmSink,
    CalibrationFileSink,
    ConsoleSink,
    EventBus,
    JsonEventSink,
    RecordingMarkSink,
    TorchSink,
    Trace,
    is_alarm,
)
from wifi_sensing.model import Event, Frame

T = 1_796_000_000.25


def state_event(prev, new, sender="presence"):
    return Event(T, sender, "state_change", {"previous": prev, "state": new,
                                             "motion_score": 2.5, "deviation_score": 0.5,
                                             "window": 3})


def calibration_event():
    return Event(T, "pipeline", "calibration_finished", {
        "calibration": {
            "format": formats.CALIBRATION_FORMAT, "version": formats.CALIBRATION_VERSION,
            "context": {"n_frames": 201, "rate": 10.05},
            "filters": {"subcarrier_mask": {"length": 4, "mask": [0, 1, 1, 0]}},
            "detectors": {"presence": {"motion_threshold": 0.03, "deviation_threshold": 0.4,
                                       "window": 10}},
        },
        "summary": {"presence": "opis"},
    })


def test_bus_strict_and_tolerant():
    seen = []
    bus = EventBus()
    bus.subscribe(seen.append, kinds=["a"])
    bus.publish(Event(1.0, "x", "a"))
    bus.publish(Event(1.0, "x", "b"))
    assert [e.kind for e in seen] == ["a"]

    def broken(_):
        raise RuntimeError("zepsuty")

    strict = EventBus()
    strict.subscribe(broken)
    with pytest.raises(RuntimeError):
        strict.publish(Event(1.0, "x", "a"))

    logs, after = [], []
    tolerant = EventBus(strict=False, log=logs.append)
    tolerant.subscribe(broken)
    tolerant.subscribe(after.append)
    tolerant.publish(Event(1.0, "x", "a"))
    assert len(after) == 1 and "zepsuty" in logs[0]


def test_alarm_only_from_empty_to_presence():
    logs = []
    sink = AlarmSink(logs.append)
    sink(state_event("PUSTO", "OBECNOSC_RUCH"))
    sink(state_event("PUSTO", "OBECNOSC_BEZ_RUCHU"))
    sink(state_event("OBECNOSC_RUCH", "PUSTO"))
    sink(state_event("OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU"))
    assert len(logs) == 2 and all(line.startswith("[ALARM") for line in logs)
    assert not is_alarm(Event(T, "pipeline", "label", {}))



def test_torch_on_only_for_presence():
    torch = SimpleNamespace(anybody_here=False)
    sink = TorchSink(torch)
    sink(state_event("PUSTO", "OBECNOSC_RUCH"))
    assert torch.anybody_here is True
    sink(state_event("OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU"))
    assert torch.anybody_here is True
    sink(state_event("OBECNOSC_BEZ_RUCHU", "PUSTO"))
    assert torch.anybody_here is False
    sink(state_event("PUSTO", "OBECNOSC_RUCH", sender="other"))   # inny detektor
    sink(Event(T, "pipeline", "label", {"label": "OBECNOSC_RUCH"}))  # etykieta to nie wynik
    assert torch.anybody_here is False


def test_torch_off_when_calibration_changes_detector_state():
    torch = SimpleNamespace(anybody_here=True)
    sink = TorchSink(torch)
    sink(Event(T, "pipeline", "calibration_started", {"ignored": True}))  # stan bez zmian
    assert torch.anybody_here is True
    for kind in ("calibration_started", "calibration_finished", "calibration_failed",
                 "calibration_loaded"):
        torch.anybody_here = True
        sink(Event(T, "pipeline", kind, {"ignored": False}))
        assert torch.anybody_here is False, kind

def test_console_messages():
    logs = []
    sink = ConsoleSink(logs.append)
    sink(state_event("PUSTO", "OBECNOSC_RUCH"))       # alarm -> wypisuje AlarmSink
    sink(state_event("OBECNOSC_RUCH", "PUSTO"))
    sink(Event(T, "pipeline", "label", {"label": "PUSTO", "recorded": False}))
    sink(Event(T, "pipeline", "calibration_failed", {"reason": "zle"}))
    sink(Event(T, "pipeline", "calibration_started", {"delay_s": 2.0, "duration_s": 20.0,
                                                      "ignored": False}))
    sink(Event(T, "pipeline", "device_log", {"line": "boot"}))
    assert logs[0].startswith("[OBECNOSC ") and "OBECNOSC_RUCH -> PUSTO" in logs[0]
    assert "nagrywanie wylaczone" in logs[1]
    assert logs[2] == "[BLAD KALIBRACJI] zle"
    assert "Za 2 s rozpocznie sie 20-sekundowy" in logs[4]
    assert logs[5] == "[ESP32] boot"


def test_console_serial_lag_messages():
    logs = []
    sink = ConsoleSink(logs.append)
    sink(Event(T, "pipeline", "serial_lag", {"lag_s": 3.27, "active": True}))
    sink(Event(T, "pipeline", "serial_lag", {"lag_s": 0.1, "active": False}))
    assert logs[0].startswith("[UWAGA] Program nie nadaza") and "3.3 s" in logs[0]
    assert logs[1] == "[OK] Opoznienie odbioru wrocilo do normy (0.1 s)"


def _frame(t, n=4):
    return Frame(t, "x", 123, np.arange(2 * n), np.array([0.0] + [3.0] * (n - 1)))


def test_json_event_file(tmp_path):
    frames = SimpleNamespace(recent_frames=deque(_frame(T - i) for i in range(5)),
                             label="OBECNOSC_RUCH")
    logs = []
    sink = JsonEventSink(tmp_path / "zdarzenia", frames, logs.append)
    sink(state_event("PUSTO", "OBECNOSC_RUCH"))
    sink(Event(T, "pipeline", "label", {}))       # inne typy pomijane
    files = list((tmp_path / "zdarzenia").glob("*.json"))
    assert len(files) == 1 and files[0].name.startswith("event_obecnosc_obecnosc_ruch_")
    record = json.loads(files[0].read_text(encoding="utf-8"))
    assert record["event_type"] == "obecnosc_obecnosc_ruch"
    assert record["previous_state"] == "PUSTO" and record["label"] == "OBECNOSC_RUCH"
    assert record["motion_score"] == 2.5
    assert len(record["data"]) == 3                 # okno detektora
    assert record["data"][0]["mean_amplitude"] == 3.0
    assert record["data"][0]["timestamp"] == 123


def test_calibration_file_and_marks(tmp_path):
    rec_path = tmp_path / "r.tsv"
    recorder = formats.RecordingWriter(rec_path, {})
    bus = EventBus()
    bus.subscribe(CalibrationFileSink(tmp_path / "kalibracje"))
    bus.subscribe(RecordingMarkSink(recorder))
    event = calibration_event()
    bus.publish(event)
    bus.publish(state_event("PUSTO", "OBECNOSC_RUCH"))
    bus.publish(Event(T, "pipeline", "calibration_failed", {"reason": "zle"}))
    bus.publish(Event(T, "inny", "zdarzenie", {"score": 1.0}))
    bus.publish(Event(T, "pipeline", "label", {}))   # nie jest znacznikiem
    recorder.close()

    saved = event.data["file"]
    assert formats.read_calibration(saved) == event.data["calibration"]

    _, entries = formats.read_recording(rec_path)
    marks = [formats.split_mark(e.payload) for e in entries]
    assert marks[0] == ("KALIBRACJA_KONIEC", {"plik": saved, "prog_ruchu": 0.03,
                                              "prog_odchylenia": 0.4, "okno": 10,
                                              "pakiety_na_s": 10.05})
    assert marks[1] == ("STAN", {"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH",
                                 "wynik_ruchu": 2.5, "wynik_odchylenia": 0.5})
    assert marks[2] == ("KALIBRACJA_BLAD", {"opis": "zle"})
    assert marks[3][0] == "ZDARZENIE" and marks[3][1]["nadawca"] == "inny"
    assert len(marks) == 4 and all(e.time == T for e in entries)


def test_trace_collects_events():
    trace = Trace()
    trace(Event(1.0, "pipeline", "label", {"label": "A", "changed": True}))
    trace(Event(2.0, "pipeline", "label", {"label": "A", "changed": False}))
    trace(Event(3.0, "pipeline", "calibration_started", {"excluded_until": 25.0}))
    trace(calibration_event())
    trace(Event(4.0, "pipeline", "calibration_failed", {"reason": "x"}))
    trace(state_event("PUSTO", "OBECNOSC_RUCH"))
    trace(state_event("PUSTO", "X", sender="other"))
    trace(Event(5.0, "recording", "recorded_mark",
                {"name": "STAN", "data": {"poprzedni": "PUSTO", "stan": "OBECNOSC_RUCH"}}))
    assert trace.label_changes == [(1.0, "A")]
    assert trace.calibration_intervals == [(3.0, 25.0)]
    assert len(trace.calibrations) == 1 and trace.calibration_errors == ["x"]
    assert trace.transitions == [(T, "PUSTO", "OBECNOSC_RUCH")]
    assert trace.live_transitions == [(5.0, "PUSTO", "OBECNOSC_RUCH")]
