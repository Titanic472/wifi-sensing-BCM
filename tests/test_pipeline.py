"""Testy potoku: determinizm, kolejka komend, kalibracja, obserwacje."""

import threading
import time

import numpy as np
import pytest

from recordings import DEFAULT_SEGMENTS, T0, build_entries, write_recording
from wifi_sensing import formats
from wifi_sensing.app import build_pipeline, recording_metadata, replay_recording
from wifi_sensing.config import Config
from wifi_sensing.events import RecordingMarkSink, Trace
from wifi_sensing.model import (
    LABEL,
    MARK,
    RAW,
    Entry,
    LoadCalibration,
    SetLabel,
    StartCalibration,
    State,
)
from wifi_sensing.sources import RecordingSource


def make_cfg(delay=2.0, duration=20.0):
    cfg = Config()
    cfg.calibration.delay_s = delay
    cfg.calibration.duration_s = duration
    return cfg


class ScriptedSource:
    """Wpisy z listy; po wpisie nr i "GUI" wysyla komendy z script[i]."""

    source_id = "scripted"

    def __init__(self, entries, pipeline, script):
        self.entries = entries
        self.pipeline = pipeline
        self.script = script
        self._last = entries[0].time

    def __iter__(self):
        for i, entry in enumerate(self.entries):
            self._last = entry.time
            yield entry
            for command in self.script.get(i, []):
                self.pipeline.submit(command)

    def clock(self):
        return round(self._last + 0.0004, 6)

    def close(self):
        pass


def calibration_v2(seed=31):
    """Kalibracja (format v2) policzona na osobnym nagraniu pustego pokoju."""
    p = build_pipeline(make_cfg())
    p.run(build_entries([(0, "PUSTO")], 25, seed=seed, commands=[(0, "calibrate", None)]))
    assert p.calibrated
    return p.calibration


def test_live_and_replay_are_identical(tmp_path):
    cfg = make_cfg()
    entries = build_entries(DEFAULT_SEGMENTS, 75, seed=3)
    pipeline = build_pipeline(cfg)
    source = ScriptedSource(entries, pipeline, {
        0: [SetLabel("PUSTO"), StartCalibration()],
        300: [SetLabel("OBECNOSC_RUCH")],
        420: [SetLabel("OBECNOSC_BEZ_RUCHU")],
        540: [StartCalibration()],
        600: [LoadCalibration(calibration_v2(), "x.json"), SetLabel("OBECNOSC_RUCH")],
        650: [SetLabel("PUSTO")],
    })
    path = tmp_path / "live.tsv"
    recorder = formats.RecordingWriter(path, recording_metadata(cfg, source, "test"))
    pipeline.recorder = recorder
    pipeline.bus.subscribe(RecordingMarkSink(recorder))
    live = Trace().attach(pipeline)
    pipeline.run(source)
    recorder.close()

    replayed = replay_recording(path).trace
    assert replayed.samples == live.samples
    assert replayed.transitions == live.transitions
    assert replayed.label_changes == live.label_changes
    assert replayed.calibration_intervals == live.calibration_intervals
    assert replayed.calibrations == live.calibrations
    assert replayed.live_transitions == live.transitions
    assert len(live.transitions) >= 3 and len(live.label_changes) == 5


def test_commands_before_run_are_fifo_and_stamped_with_clock(tmp_path):
    entries = build_entries([(0, "PUSTO")], 3, seed=1, extras=False)
    pipeline = build_pipeline(make_cfg())
    pipeline.set_label("PUSTO")
    pipeline.request_calibration()
    pipeline.set_label("OBECNOSC_RUCH")
    path = tmp_path / "r.tsv"
    pipeline.recorder = formats.RecordingWriter(path, {})
    source = ScriptedSource(entries, pipeline, {})
    pipeline.run(source)
    pipeline.recorder.close()

    _, written = formats.read_recording(path)
    t_first = round(entries[0].time + 0.0004, 6)
    assert written[:3] == [
        (t_first, LABEL, "PUSTO"),
        (t_first, MARK, "KALIBRACJA_START"),
        (t_first, LABEL, "OBECNOSC_RUCH"),
    ]
    assert [e.kind for e in written[3:]] == [RAW] * len(entries)


def test_commands_are_applied_between_entries():
    entries = build_entries([(0, "PUSTO")], 2, seed=1, extras=False)
    pipeline = build_pipeline(make_cfg())
    seen = []
    pipeline.bus.subscribe(lambda e: seen.append((e.time, e.data["label"])), kinds=["label"])
    observed = []
    pipeline.add_observer(lambda o: observed.append((o.time, o.label)))
    pipeline.run(ScriptedSource(entries, pipeline, {4: [SetLabel("A"), SetLabel("B")]}))
    # Komendy wyslane po wpisie 4 sa wykonane po nastepnym wpisie (5), przed wpisem 6
    assert seen == [(round(entries[5].time + 0.0004, 6), "A"),
                    (round(entries[5].time + 0.0004, 6), "B")]
    assert observed[5] == (entries[5].time, None)
    assert observed[6] == (entries[6].time, "B")


def test_commands_from_other_thread_keep_order():
    stop = threading.Event()

    class SlowSource:
        source_id = "slow"

        def __iter__(self):
            n = 0
            while not stop.is_set():
                time.sleep(0.002)
                n += 1
                yield Entry(T0 + n, RAW, "RSSI,1,-40") if n % 2 else None

        def clock(self):
            return formats.now()

    pipeline = build_pipeline(make_cfg())
    labels = []
    pipeline.bus.subscribe(lambda e: labels.append(e.data["label"]), kinds=["label"])
    worker = threading.Thread(target=pipeline.run, args=(SlowSource(),))
    worker.start()
    for i in range(50):
        pipeline.set_label(f"L{i}")
    deadline = time.monotonic() + 5
    while len(labels) < 50 and time.monotonic() < deadline:
        time.sleep(0.01)
    pipeline.stop()
    stop.set()
    worker.join(5)
    assert labels == [f"L{i}" for i in range(50)]


def _frame_entry(t, value=20):
    vals = [0] * 12 + [value, 0] * 52 + [0] * 12
    return Entry(t, RAW, "CSI,0," + ",".join(map(str, vals)))


def test_calibration_window_timing():
    """Ramki < t + opoznienie pomijane; zbieranie do pierwszej ramki z czasem >= koniec (wlacznie)."""
    pipeline = build_pipeline(make_cfg(delay=1.0, duration=4.0))
    finished = []
    pipeline.bus.subscribe(lambda e: finished.append(e), kinds=["calibration_finished"])
    t = 100.0
    pipeline.process_entry(formats.entry_for_command(StartCalibration(), t))
    rng = np.random.default_rng(0)
    times = [t + 0.1 * i for i in range(0, 80)]
    for ti in times:
        pipeline.process_entry(_frame_entry(round(ti, 6), int(rng.integers(15, 25))))
        if finished:
            break
    ctx = finished[0].data["calibration"]["context"]
    collected = [ti for ti in times if round(ti, 6) >= t + 1.0]
    end = next(round(ti, 6) for ti in collected if round(ti, 6) - (t + 1.0) >= 4.0)
    n = len([ti for ti in collected if round(ti, 6) <= end])
    assert ctx["end"] == end
    assert ctx["n_frames"] == n
    assert ctx["rate"] == n / (end - (t + 1.0))
    assert finished[0].time == end


def test_observation_for_every_parsed_frame():
    entries = build_entries([(0, "PUSTO")], 30, seed=2, extras=True,
                            commands=[(5, "calibrate", None)])
    pipeline = build_pipeline(make_cfg())
    obs = []
    pipeline.add_observer(obs.append)
    pipeline.run(entries)
    n_parsed = 0
    for e in entries:
        if e.kind == RAW and e.payload.startswith("CSI,"):
            try:
                formats.parse_csi_line(e.payload)
                n_parsed += 1
            except ValueError:
                pass
    assert len(obs) == n_parsed
    assert any(o.calibrating for o in obs)
    assert obs[0].detectors["presence"]["state"] == State.NO_CALIBRATION.value
    # pakiet o innej dlugosci po kalibracji: obserwacja jest, ale nie przeszedl filtrow
    other = [o for o in obs if len(o.frame.amplitudes) != 64 and not o.calibrating]
    assert other and not any(o.accepted for o in other)


def test_recalibration_resets_detector():
    cfg = make_cfg()
    entries = build_entries(DEFAULT_SEGMENTS, 35, seed=8, commands=[(0, "calibrate", None)])
    pipeline = build_pipeline(cfg)
    pipeline.run(entries)
    presence = pipeline.detector("presence")
    assert pipeline.calibrated and len(presence.history) > 0
    pipeline.process_entry(formats.entry_for_command(StartCalibration(), entries[-1].time))
    assert not pipeline.calibrated and pipeline.calibration is None
    assert presence.state == State.CALIBRATING and presence.calibration is None
    assert len(presence.history) == 0 and len(presence._window) == 0
    assert pipeline.filters[0].mask is None


def test_calibration_events_and_failure():
    pipeline = build_pipeline(make_cfg(delay=0.0, duration=1.0))
    events = []
    pipeline.bus.subscribe(events.append)
    pipeline.run(build_entries([(0, "PUSTO")], 5, seed=1, extras=False,
                               commands=[(0, "calibrate", None)]))
    kinds = [e.kind for e in events]
    assert kinds[0] == "calibration_started"
    assert "calibration_failed" in kinds and "calibration_finished" not in kinds
    failed = events[kinds.index("calibration_failed")]
    assert failed.data["reason"].startswith("Za malo pakietow")
    assert pipeline.detector("presence").state == State.NO_CALIBRATION


def test_load_v1_and_v2_give_same_result():
    cal = calibration_v2()
    p = cal["detectors"]["presence"]
    m = cal["filters"]["subcarrier_mask"]
    v1 = {"dlugosc": m["length"], "maska": m["mask"], "profil": p["profile"],
          "odchylenie": p["std"], "okno": p["window"], "krok": p["step"],
          "prog_ruchu": p["motion_threshold"], "prog_odchylenia": p["deviation_threshold"],
          "pakiety_na_s": p["packets_per_s"], "liczba_pakietow": p["n_frames"],
          "utworzono": "2026-12-01T12:00:00"}
    results = []
    for data in (cal, v1):
        entries = build_entries(DEFAULT_SEGMENTS, 70, seed=14,
                                commands=[(0.5, "load", data)])
        pipeline = build_pipeline(make_cfg())
        trace = Trace().attach(pipeline)
        pipeline.run(entries)
        results.append(trace)
    assert results[0].samples == results[1].samples
    assert len(results[0].transitions) >= 2


def test_broken_loaded_calibration_reports_error():
    pipeline = build_pipeline(make_cfg())
    events = []
    pipeline.bus.subscribe(events.append)
    bad = {"format": formats.CALIBRATION_FORMAT, "version": 2, "filters": {}, "detectors": {}}
    pipeline.process_entry(formats.entry_for_command(LoadCalibration(bad), 1.0))
    assert events[-1].kind == "calibration_failed" and events[-1].data["load"]
    assert not pipeline.calibrated
    with pytest.raises(ValueError):
        pipeline.load_calibration({"cos": 1})


def test_ignore_calibration_entries_for_external_calibration(tmp_path):
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=15, commands=[(0, "calibrate", None)])
    path = write_recording(tmp_path / "r.tsv", entries)
    pipeline = build_pipeline(make_cfg(), follow_calibration_entries=False)
    pipeline.apply_calibration(calibration_v2())
    trace = Trace().attach(pipeline)
    pipeline.run(RecordingSource(path))
    assert trace.calibrations == []
    assert trace.calibration_intervals == [(entries[0].time, entries[0].time + 2.0 + 20.0)]
    assert trace.samples[0][3] == State.EMPTY.value  # detekcja od pierwszej ramki


def test_calibrate_on_other_frames():
    p1 = build_pipeline(make_cfg())
    frames = []
    p1.add_observer(lambda o: frames.append(o.frame))
    p1.run(build_entries([(0, "PUSTO")], 30, seed=16))
    p2 = build_pipeline(make_cfg())
    cal = p2.calibrate_on(frames, frames[0].time, frames[-1].time)
    assert p2.calibrated and cal["context"]["n_frames"] == len(frames)


def test_snapshot_only_when_enabled():
    entries = build_entries([(0, "PUSTO")], 3, seed=1, commands=[(0, "calibrate", None)])
    p = build_pipeline(make_cfg())
    p.run(entries)
    assert p.snapshot is None
    p = build_pipeline(make_cfg(), keep_snapshots=True)
    p.run(entries)
    snap = p.snapshot
    assert snap.calibration_run is not None and snap.n_frames > 0
    assert len(snap.recent_amplitudes) == 20
    assert snap.detectors["presence"]["state"] == State.CALIBRATING.value
