"""
Skladanie aplikacji z elementow: potok z konfiguracji, odbiorcy zdarzen,
nagrywanie, watek przetwarzania, GUI albo tryb bez okna. Tu (a nie w potoku)
sa wszystkie decyzje "co podlaczyc".
"""

from __future__ import annotations

import re
import threading
import time
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any, Dict, List

from . import __version__
from .config import build_detectors, build_filters, config_from_metadata, legacy_detector_params
from .events import (
    AlarmSink,
    CalibrationFileSink,
    ConsoleSink,
    EventBus,
    JsonEventSink,
    RecordingMarkSink,
    Trace,
)
from .formats import RecordingWriter, read_calibration
from .model import LABEL_KEYS, State
from .pipeline import Pipeline
from .sources import RecordingSource


def build_pipeline(cfg, *, bus=None, keep_snapshots=False, follow_calibration_entries=True):
    """Potok z filtrami i detektorami z konfiguracji (bez odbiorcow I/O)."""
    return Pipeline(
        build_filters(cfg), build_detectors(cfg),
        bus=bus if bus is not None else EventBus(),
        calibration_delay_s=cfg.calibration.delay_s,
        calibration_s=cfg.calibration.duration_s,
        keep_snapshots=keep_snapshots,
        follow_calibration_entries=follow_calibration_entries,
    )


def recording_path(directory, name):
    """nagrania/<nazwa>_<data_czas>.tsv (nazwa oczyszczona ze znakow specjalnych)."""
    safe = re.sub(r"[^A-Za-z0-9_-]+", "_", name).strip("_") or "nagranie"
    stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
    return Path(directory) / f"{safe}_{stamp}.tsv"


def recording_metadata(cfg, source, note=None):
    """
    Metadane nagrania. Stare klucze zostaja (stary ocena_nagrania.py dalej je
    czyta); "config" to pelna konfiguracja, z ktorej korzysta odtworzenie.
    """
    return {
        "start": datetime.now().isoformat(),
        "port": getattr(source, "port", None),
        "baudrate": getattr(source, "baudrate", None),
        "opis": note,
        "detektor": legacy_detector_params(cfg),
        "klawisze_etykiet": LABEL_KEYS,
        "zrodlo": getattr(source, "source_id", None),
        "program": f"wifi_sensing {__version__}",
        "config": cfg.to_dict(),
    }


class Monitor:
    """
    Aplikacja na zywo: zrodlo + potok + odbiorcy (konsola, alarm, pliki JSON,
    kalibracje, znaczniki w nagraniu) i watek przetwarzania.
    """

    def __init__(self, cfg, source, *, log=print, keep_snapshots=False):
        self.cfg = cfg
        self.source = source
        self.log = log
        self.pipeline = build_pipeline(cfg, bus=EventBus(strict=False),
                                       keep_snapshots=keep_snapshots)
        self.recorder = None
        self._thread = None
        self._error = None

        bus = self.pipeline.bus
        bus.subscribe(CalibrationFileSink(cfg.output.calibration_dir))
        self._marks = bus.subscribe(RecordingMarkSink())  # po zapisie kalibracji
        bus.subscribe(AlarmSink(log))
        console = bus.subscribe(ConsoleSink(log))
        self.pipeline.add_observer(console.observe)
        bus.subscribe(JsonEventSink(cfg.output.events_dir, self.pipeline, log))

    # Wszystkie metody ponizej wolac z watku glownego / GUI.

    def start_recording(self, path, note=None, label=State.EMPTY.value):
        """Wolac przed start(): nagranie obejmuje wszystko od poczatku."""
        if self._thread is not None:
            raise RuntimeError("nagrywanie trzeba wlaczyc przed start()")
        self.recorder = RecordingWriter(path, recording_metadata(self.cfg, self.source, note))
        self.pipeline.recorder = self.recorder
        self._marks.recorder = self.recorder
        self.pipeline.set_label(label)
        self.log(f"[NAGRANIE] Zapis do {path} (etykieta poczatkowa: {label})")
        self.log("[NAGRANIE] Etykiety w oknie wykresow: "
                 + ", ".join(f"{k} = {v}" for k, v in LABEL_KEYS.items()))

    def set_label(self, label):
        self.pipeline.set_label(label)

    def start_calibration(self):
        self.pipeline.request_calibration()

    def load_calibration(self, path):
        """ValueError/OSError od razu, gdy pliku nie da sie wczytac."""
        self.pipeline.load_calibration(read_calibration(path), path)

    def start(self):
        self._thread = threading.Thread(target=self._run, name="wifi-sensing", daemon=True)
        self._thread.start()
        return self._thread

    def _run(self):
        self.log("Rozpoczynam zbieranie danych CSI...")
        try:
            self.pipeline.run(self.source)
        except Exception as e:  # noqa: BLE001 - komunikat zamiast cichej smierci watku
            self._error = e
            self.log(f"[BLAD] Blad przetwarzania danych: {type(e).__name__}: {e}")
        self.log("Zbieranie danych zatrzymane")

    @property
    def running(self):
        return self._thread is not None and self._thread.is_alive()

    def wait(self, duration_s=None):
        """Czeka na koniec zrodla albo uplyw duration_s (czas rzeczywisty)."""
        deadline = None if duration_s is None else time.monotonic() + duration_s
        while self.running:
            if deadline is not None and time.monotonic() >= deadline:
                return
            self._thread.join(timeout=0.2)

    def stop(self, timeout=5.0):
        self.log("Zatrzymuje monitoring...")
        self.pipeline.stop()
        self.source.close()
        if self._thread is not None:
            self._thread.join(timeout=timeout)
        if self.recorder is not None:
            self.recorder.close()
            self.log(f"[NAGRANIE] Zapisano {self.recorder.lines_written} wpisow "
                     f"w {self.recorder.path}")

    @property
    def state(self):
        presence = self.pipeline.detector("presence")
        return None if presence is None else presence.state.value


def run_monitor(cfg, source, *, gui=True, duration_s=None, log=print):
    """
    Pelny przebieg na zywo (monitor i simulate). Zwraca kod wyjscia.
    duration_s: po ilu sekundach (czas rzeczywisty) zakonczyc; None = do
    zamkniecia okna, Ctrl+C albo konca zrodla.
    """
    monitor = Monitor(cfg, source, log=log, keep_snapshots=gui)
    try:
        # Nagrywanie startuje przed kalibracja, zeby kalibracja tez byla w pliku
        if cfg.recording.enabled:
            monitor.start_recording(recording_path(cfg.output.recordings_dir, cfg.recording.name),
                                    note=cfg.recording.note, label=cfg.recording.label)
        if cfg.calibration.load:
            try:
                monitor.load_calibration(cfg.calibration.load)
            except (OSError, ValueError) as e:
                log(f"[BLAD] Nie udalo sie wczytac kalibracji {cfg.calibration.load}: {e}")
                return 1
        else:
            monitor.start_calibration()

        log("Laboratorium uruchomione")
        if gui:
            log("Wykresy otworza sie w osobnym oknie ('k' = ponowna kalibracja)")
            log("")
            from .gui import run_gui
            monitor.start()
            run_gui(monitor.pipeline)
        else:
            log("Tryb bez okna (Ctrl+C konczy)")
            log("")
            monitor.start()
            monitor.wait(duration_s)
    except KeyboardInterrupt:
        pass
    finally:
        monitor.stop()
        log("Laboratorium zatrzymane. Do widzenia!")
    return 0 if monitor._error is None else 1


# ------------------------------------------------------------ odtwarzanie

@dataclass
class ReplayResult:
    trace: Trace
    config: Any
    metadata: Dict[str, Any]
    entries: List[Any]
    pipeline: Pipeline


def replay_recording(path, cfg=None, detector="presence"):
    """
    Przepuszcza nagranie przez potok (ta sama sciezka co na zywo).
    Bez `cfg` uzywa konfiguracji zapisanej w nagraniu.
    """
    source = RecordingSource(path)
    cfg = cfg if cfg is not None else config_from_metadata(source.metadata)
    pipeline = build_pipeline(cfg)
    trace = Trace(detector).attach(pipeline)
    pipeline.run(source)
    return ReplayResult(trace, cfg, source.metadata, source.entries, pipeline)
