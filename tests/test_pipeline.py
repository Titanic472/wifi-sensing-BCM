"""Testy potoku: determinizm, kolejka komend, kalibracja, obserwacje."""

import threading
import time

import numpy as np
import pytest

from recordings import DEFAULT_SEGMENTS, T0, build_entries, write_recording
from wifi_sensing import formats
from wifi_sensing.app import build_pipeline, recording_metadata, replay_recording
from wifi_sensing.config import Config
from wifi_sensing.events import RecordingMarkSink, TorchSink, Trace
from wifi_sensing.model import (
    LABEL,
    MARK,
    PRESENCE_STATES,
    RAW,
    Entry,
    LoadCalibration,
    SetLabel,
    StartCalibration,
    State,
)
from wifi_sensing.pipeline import ReceiveLag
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


def reference_calibration(seed=31):
    """Kalibracja policzona na osobnym nagraniu pustego pokoju."""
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
        600: [LoadCalibration(reference_calibration(), "x.json"), SetLabel("OBECNOSC_RUCH")],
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


def test_load_calibration_command_enables_detection():
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=14,
                            commands=[(0.5, "load", reference_calibration())])
    pipeline = build_pipeline(make_cfg())
    trace = Trace().attach(pipeline)
    pipeline.run(entries)
    assert pipeline.calibrated and trace.calibration_errors == []
    assert len(trace.transitions) >= 2


def test_broken_loaded_calibration_reports_error():
    pipeline = build_pipeline(make_cfg())
    events = []
    pipeline.bus.subscribe(events.append)
    bad = {"format": formats.CALIBRATION_FORMAT, "version": formats.CALIBRATION_VERSION,
           "filters": {}, "detectors": {}}
    pipeline.process_entry(formats.entry_for_command(LoadCalibration(bad), 1.0))
    assert events[-1].kind == "calibration_failed" and events[-1].data["load"]
    assert "brakuje" in events[-1].data["reason"] or "nie ma sekcji" in events[-1].data["reason"]
    assert not pipeline.calibrated
    with pytest.raises(ValueError):
        pipeline.load_calibration({"cos": 1})


def test_calibration_from_older_program_version_is_rejected():
    old = dict(reference_calibration(), version=2)
    pipeline = build_pipeline(make_cfg())
    events = []
    pipeline.bus.subscribe(events.append)
    pipeline.process_entry(formats.entry_for_command(LoadCalibration(old), 1.0))
    assert events[-1].kind == "calibration_failed"
    assert "skalibruj od nowa" in events[-1].data["reason"]
    assert not pipeline.calibrated


def test_ignore_calibration_entries_for_external_calibration(tmp_path):
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=15, commands=[(0, "calibrate", None)])
    path = write_recording(tmp_path / "r.tsv", entries)
    pipeline = build_pipeline(make_cfg(), follow_calibration_entries=False)
    pipeline.apply_calibration(reference_calibration())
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


# ------------------------------------------------------- opoznienie odbioru

def test_receive_lag_quiet_while_program_keeps_up():
    lag = ReceiveLag()
    for i in range(1000):   # 100 s, staly przesuniecie + drobny jitter
        assert lag.update(T0 + i * 0.1 + 0.003 * (i % 3), 5000 + i * 100) is None
    assert lag.max_lag_s < 0.01


def test_receive_lag_warns_repeats_and_recovers():
    lag = ReceiveLag(warning_s=1.0, repeat_s=10.0)
    events = []
    t = T0
    for i in range(400):            # komputer czyta 1.5x wolniej niz ESP32 nadaje
        t = T0 + i * 0.15
        events.append((t, lag.update(t, i * 100)))
    warnings = [(t, e) for t, e in events if e is not None]
    assert all(e["active"] for _, e in warnings)
    assert warnings[0][1]["lag_s"] > 1.0
    gaps = [b[0] - a[0] for a, b in zip(warnings, warnings[1:])]
    assert gaps and min(gaps) >= 10.0 - 1e-6     # powtorzenia co >= 10 s
    assert lag.max_lag_s == pytest.approx(399 * 0.05)
    # restart ESP32 (czas ESP cofa sie): nowy punkt odniesienia, ostrzezenie gasnie
    done = lag.update(t + 0.1, 50)
    assert done == {"lag_s": 0.0, "active": False}
    assert lag.update(t + 0.2, 150) is None


def test_pipeline_publishes_serial_lag():
    entries = build_entries([(0, "PUSTO")], 20, seed=5)
    stretched = [Entry(round(T0 + (e.time - T0) * 1.5, 6), e.kind, e.payload) for e in entries]
    pipeline = build_pipeline(make_cfg())
    events = []
    pipeline.bus.subscribe(events.append)
    pipeline.run(stretched)
    lag_events = [e for e in events if e.kind == "serial_lag"]
    assert lag_events and lag_events[0].sender == "pipeline" and lag_events[0].data["active"]
    assert pipeline.lag.max_lag_s > 5.0
    normal = build_pipeline(make_cfg())
    normal_events = []
    normal.bus.subscribe(normal_events.append)
    normal.run(entries)
    assert not [e for e in normal_events if e.kind == "serial_lag"]


class RecordingTorch:
    """Cel TorchSink zapisujacy kazde ustawienie anybody_here."""

    def __init__(self):
        self.values = []

    @property
    def anybody_here(self):
        return self.values[-1] if self.values else False

    @anybody_here.setter
    def anybody_here(self, value):
        self.values.append(value)


def test_torch_follows_presence_state_after_every_frame():
    # Obecnosc 28-60 s; ponowna kalibracja w 34 s (w trakcie obecnosci) musi zgasic latarke
    entries = build_entries(DEFAULT_SEGMENTS, 75, seed=3,
                            commands=[(0, "calibrate", None), (34, "calibrate", None)])
    pipeline = build_pipeline(make_cfg(delay=2.0, duration=20.0))
    torch = pipeline.bus.subscribe(TorchSink(RecordingTorch())).target
    positive = {s.value for s in PRESENCE_STATES}
    states = []

    def check(obs):
        state = obs.detectors["presence"]["state"]
        states.append(state)
        assert torch.anybody_here == (state in positive), (obs.time, state)

    pipeline.add_observer(check)
    pipeline.run(entries)
    assert positive & set(states) and State.CALIBRATING.value in states
    assert True in torch.values and torch.values[-1] is False
