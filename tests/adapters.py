"""
Adapter: JEDYNE miejsce w testach regresji, ktore wola API produkcyjne.

Testy i skrypt make_golden.py rozmawiaja tylko z ta warstwa. Od fazy 1
adapter korzysta z pakietu `wifi_sensing`; zwracane struktury sa takie same
jak w fazie 0, wiec oczekiwane wyniki w tests/data/ zostaja bez zmian.

Kontrakt (nazwy w stylu angielskim, wartosci stanow bez zmian):

    STATE_EMPTY, STATE_MOTION, STATE_STATIC     'PUSTO', 'OBECNOSC_RUCH', 'OBECNOSC_BEZ_RUCHU'
    KIND_RAW, KIND_LABEL, KIND_MARK             typy wpisow nagrania
    parse_csi_line(line) -> (esp_ms, raw_values: list[int], amplitudes: list[float])
                            ValueError dla linii niepelnej/uszkodzonej
    RecordingWriter(path, metadata, label)      .write_raw(line, time) .set_label(label, time)
                                                .mark(name, data, time) .close() .lines_written
    read_recording(path) -> (metadata: dict, entries: list[(time, kind, payload)])
    split_mark(payload) -> (name, data | None)
    now() -> float                              czas jak w nagraniu (zaokraglony do us)
    Lab(work_dir, calibration_delay_s, calibration_s)   aplikacja na zywo z udawanym portem
    replay(path) -> dict                        patrz opis przy funkcji

Metryki (summary) liczy wifi_sensing.evaluation na obserwacjach z potoku (Trace).
"""

from __future__ import annotations

from pathlib import Path

import fake_serial
from wifi_sensing import formats
from wifi_sensing.app import Monitor, replay_recording
from wifi_sensing.config import Config
from wifi_sensing.evaluation import evaluate_trace
from wifi_sensing.model import LABEL, MARK, RAW, State

STATE_EMPTY = State.EMPTY.value
STATE_MOTION = State.MOTION.value
STATE_STATIC = State.STATIC.value

KIND_RAW = RAW
KIND_LABEL = LABEL
KIND_MARK = MARK


# ------------------------------------------------------------------ formaty

def parse_csi_line(line):
    esp_ms, raw, amplitudes = formats.parse_csi_line(line)
    return esp_ms, [int(v) for v in raw], [float(a) for a in amplitudes]


def now():
    return formats.now()


RecordingWriter = formats.RecordingWriter
read_recording = formats.read_recording
split_mark = formats.split_mark


# --------------------------------------------------------------- aplikacja

class Lab:
    """Aplikacja na zywo (Monitor + SerialSource) podlaczona do udawanego portu."""

    def __init__(self, work_dir, calibration_delay_s=2.0, calibration_s=20.0):
        fake_serial.install()
        from wifi_sensing.sources import SerialSource

        work_dir = Path(work_dir)
        cfg = Config()
        cfg.calibration.delay_s = calibration_delay_s
        cfg.calibration.duration_s = calibration_s
        cfg.output.events_dir = str(work_dir / "events")
        cfg.output.calibration_dir = str(work_dir / "calibrations")
        cfg.serial.port = "FAKE"
        self._monitor = Monitor(cfg, SerialSource("FAKE", 115200))

    def start_recording(self, path, note=None, label=STATE_EMPTY):
        self._monitor.start_recording(path, note=note, label=label)

    def set_label(self, label):
        self._monitor.set_label(label)

    def start_calibration(self):
        self._monitor.start_calibration()

    def start_monitoring(self):
        self._monitor.start()

    def stop_monitoring(self):
        self._monitor.stop()

    @property
    def state(self):
        return self._monitor.state


# ---------------------------------------------------------------- odtwarzanie

def _calibration_dict(cal):
    presence = cal["detectors"]["presence"]
    return {
        "motion_threshold": presence["motion_threshold"],
        "deviation_threshold": presence["deviation_threshold"],
        "window": presence["window"],
        "step": presence["step"],
        "packets_per_s": presence["packets_per_s"],
        "active_subcarriers": int(sum(cal["filters"]["subcarrier_mask"]["mask"])),
        "n_packets": presence["n_frames"],
    }


def _summary_from_trace(trace, tolerance_s):
    """Metryki z wifi_sensing.evaluation (te same klucze co w tests/data/*.expected.json)."""
    return evaluate_trace(trace, tolerance_s)[1]


def replay(path, tolerance_s=3.0):
    """
    Odtwarza nagranie przez potok i ocenia je wzgledem etykiet.

    Returns (zwykle struktury, tylko JSON-owe typy):
        transitions        [[t, prev, new], ...] z odtworzenia
        live_transitions   [[t, prev, new], ...] zapisane na zywo (MARK STAN)
        calibrations       [dict, ...] kazda zakonczona kalibracja w odtworzeniu
        live_calibrations  [dict, ...] z MARK KALIBRACJA_KONIEC (zapisane na zywo)
        summary            metryki (angielskie klucze)
        n_csi_packets      ile linii CSI przeszlo przez detektor
        duration_s         czas od pierwszego do ostatniego wpisu
        calibration_errors lista komunikatow
    """
    result = replay_recording(path)
    trace = result.trace
    entries = result.entries

    live_cal = []
    for t, name, data in trace.recorded_marks:
        if name == formats.MARK_CALIBRATION_END and data:
            live_cal.append({
                "motion_threshold": data["prog_ruchu"],
                "deviation_threshold": data["prog_odchylenia"],
                "window": data["okno"],
                "packets_per_s": data["pakiety_na_s"],
            })

    return {
        "transitions": [[t, a, b] for t, a, b in trace.transitions],
        "live_transitions": [[t, a, b] for t, a, b in trace.live_transitions],
        "calibrations": [_calibration_dict(c) for c in trace.calibrations],
        "live_calibrations": live_cal,
        "summary": _summary_from_trace(trace, tolerance_s),
        "n_csi_packets": len(trace.samples),
        "duration_s": (entries[-1][0] - entries[0][0]) if entries else 0.0,
        "calibration_errors": list(trace.calibration_errors),
    }
