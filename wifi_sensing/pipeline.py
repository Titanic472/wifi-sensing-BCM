"""
Potok: zrodlo -> parser -> filtry -> detektory -> szyna zdarzen.

Jedna sciezka dla trybu na zywo, nagrania i symulatora; wymienne jest tylko
zrodlo. Wszystko dzieje sie w jednym watku (tym, ktory wola run()).

Komendy (kalibracja, etykieta, wczytanie kalibracji) mozna wysylac z
dowolnego watku (np. z GUI). Trafiaja do kolejki; potok wykonuje je miedzy
wpisami: stempluje czasem ze zrodla (source.clock()), zamienia na wpis
nagrania (LABEL albo MARK), zapisuje do nagrania i przetwarza dokladnie tak
samo jak wpis odczytany z nagrania. Dlatego odtworzenie nagrania daje te
same decyzje co przebieg na zywo.

Kalibracja (zarzadza nia potok, nie detektor):
- znacznik KALIBRACJA_START w chwili t: od tej chwili ramki z czasem
  < t + opoznienie sa pomijane,
- potem ramki sa zbierane do pierwszej ramki, dla ktorej
  czas - (t + opoznienie) >= czas_kalibracji (ta ramka tez wchodzi),
- filtry kalibruja sie po kolei (kazdy na wyniku poprzednich), potem
  detektory; wynik to jeden slownik w formacie pliku kalibracji.
"""

from __future__ import annotations

import itertools
import queue
import threading
from collections import deque
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Dict, Optional, Tuple

from . import formats
from .events import PIPELINE, RECORDING, EventBus
from .model import (
    LABEL,
    MARK,
    RAW,
    CalibrationContext,
    Entry,
    Event,
    Frame,
    LoadCalibration,
    Observation,
    SetLabel,
    StartCalibration,
)

# Bledy, ktore oznaczaja "z tych danych nie da sie skalibrowac" (a nie blad programu)
CALIBRATION_ERRORS = (ValueError, ArithmeticError, IndexError)

# Opoznienie odbioru (patrz ReceiveLag)
LAG_WARNING_S = 1.0    # od takiego opoznienia ostrzegamy
LAG_REPEAT_S = 10.0    # co tyle sekund powtarzamy ostrzezenie, dopoki trwa


class ReceiveLag:
    """
    Pilnuje, czy program nadaza za odbiornikiem.

    Ramka ma dwa czasy: komputera (odczyt linii z portu) i ESP32 (odbior
    pakietu). Ich roznica jest stala, dopoki program czyta na biezaco. Gdy
    nie nadaza, linie czekaja w buforze portu i roznica rosnie, a decyzje
    i etykiety sa przesuniete w czasie wzgledem tego, co dzieje sie w pokoju.
    Opoznienie to roznica minus najmniejsza roznica od startu ESP32
    (cofniecie sie czasu ESP32 = restart plytki = nowy punkt odniesienia).
    """

    def __init__(self, warning_s=LAG_WARNING_S, repeat_s=LAG_REPEAT_S):
        self.warning_s = float(warning_s)
        self.repeat_s = float(repeat_s)
        self.lag_s = 0.0          # biezace opoznienie
        self.max_lag_s = 0.0      # najwieksze od poczatku przebiegu
        self._base = None
        self._last_esp_ms = None
        self._active = False
        self._last_warning = None

    def update(self, t, esp_ms):
        """
        Czas ramki (s od 1970) i czas ESP32 (ms) -> dane zdarzenia
        {"lag_s", "active"} albo None. active=True: ostrzezenie (pierwsze albo
        powtorzone), active=False: opoznienie wrocilo ponizej polowy progu.
        """
        offset = t - esp_ms / 1000.0
        if self._base is None or esp_ms < self._last_esp_ms:
            self._base = offset
        self._last_esp_ms = esp_ms
        self._base = min(self._base, offset)
        self.lag_s = offset - self._base
        self.max_lag_s = max(self.max_lag_s, self.lag_s)
        if self.lag_s > self.warning_s:
            if not self._active or t - self._last_warning >= self.repeat_s:
                self._active = True
                self._last_warning = t
                return {"lag_s": self.lag_s, "active": True}
        elif self._active and self.lag_s < self.warning_s / 2:
            self._active = False
            return {"lag_s": self.lag_s, "active": False}
        return None


@dataclass
class _CalibrationRun:
    started: float
    collect_from: float
    frames: list


@dataclass(frozen=True)
class Snapshot:
    """Niezmienna migawka stanu potoku dla GUI (czytana z innego watku)."""

    time: Optional[float]                 # czas ostatniego wpisu
    label: Optional[str]
    recording: bool
    calibrated: bool
    calibration_run: Optional[Tuple[float, float, float]]  # (start, zbieranie_od, koniec)
    detectors: Dict[str, Dict[str, Any]]  # nazwa -> snapshot() + "history"
    recent_amplitudes: tuple              # amplitudy ostatnich ramek (bez filtrow)
    n_frames: int
    last_rssi: Optional[int]


class Pipeline:
    def __init__(self, filters, detectors, bus=None, calibration_delay_s=10.0,
                 calibration_s=30.0, recorder=None, keep_snapshots=False,
                 recent_frames=1000, follow_calibration_entries=True):
        """
        Args:
            filters: lista filtrow (kolejnosc = kolejnosc przetwarzania)
            detectors: lista detektorow
            bus: EventBus (domyslnie nowy, strict)
            calibration_delay_s: czas na wyjscie z pokoju
            calibration_s: czas pomiaru pustego pokoju
            recorder: formats.RecordingWriter albo None; ustawic przed run()
            keep_snapshots: budowac migawki dla GUI (atrybut `snapshot`)
            recent_frames: ile ostatnich ramek trzymac (pliki zdarzen, GUI)
            follow_calibration_entries: False = znaczniki kalibracji z wejscia
                sa tylko odnotowane (ocena z zewnetrzna kalibracja)
        """
        self.filters = list(filters)
        self.detectors = list(detectors)
        self.bus = bus if bus is not None else EventBus()
        self.calibration_delay_s = float(calibration_delay_s)
        self.calibration_s = float(calibration_s)
        self.recorder = recorder
        self.keep_snapshots = keep_snapshots
        self.follow_calibration_entries = follow_calibration_entries

        self.label = None
        self.label_time = None
        self.last_rssi = None
        self.last_time = None
        self.n_frames = 0
        self.lag = ReceiveLag()
        self.recent_frames = deque(maxlen=recent_frames)
        self.calibrated = False
        self.calibration = None        # biezaca kalibracja (slownik pliku kalibracji)
        self.source_id = ""

        self._run = None               # trwajaca kalibracja
        self._observers = []
        self._commands = queue.SimpleQueue()
        self._stop = threading.Event()
        self._clock = None
        self._snapshot = None

    # ---------------------------------------- API dla innych watkow (GUI)

    def submit(self, command):
        """Wstawia komende do kolejki (bezpieczne z dowolnego watku)."""
        self._commands.put(command)

    def request_calibration(self):
        self.submit(StartCalibration())

    def set_label(self, label):
        self.submit(SetLabel(str(label)))

    def load_calibration(self, data, path=None):
        """Slownik w formacie pliku kalibracji; ValueError od razu, gdy format jest nieznany."""
        self.submit(LoadCalibration(formats.normalize_calibration(data),
                                    None if path is None else str(path)))

    def stop(self):
        self._stop.set()

    @property
    def stopped(self):
        return self._stop.is_set()

    @property
    def snapshot(self):
        return self._snapshot

    def clock(self):
        """Biezacy czas zrodla (dla komend i GUI)."""
        if self._clock is not None:
            return self._clock()
        if self.last_time is not None:
            return self.last_time
        return formats.now()

    def add_observer(self, observer):
        """observer(Observation) jest wolany po kazdej sparsowanej ramce CSI."""
        self._observers.append(observer)
        return observer

    def detector(self, name):
        for d in self.detectors:
            if d.name == name:
                return d
        return None

    # --------------------------------------------------- watek przetwarzania

    def run(self, source):
        """
        Przetwarza wpisy ze zrodla do jego konca albo do stop(). Zrodlo moze
        zwracac None (brak danych), wtedy potok tylko wykonuje komendy.
        """
        self._clock = getattr(source, "clock", None)
        self.source_id = getattr(source, "source_id", "")
        self.drain_commands()
        for entry in source:
            if self._stop.is_set():
                break
            if entry is not None:
                self.process_entry(entry)
            self.drain_commands()
            if self._stop.is_set():
                break

    def drain_commands(self):
        """Wykonuje komendy z kolejki (stemplowane biezacym czasem zrodla)."""
        while True:
            try:
                command = self._commands.get_nowait()
            except queue.Empty:
                return
            self.process_entry(formats.entry_for_command(command, self.clock()))

    def process_entry(self, entry):
        """Jeden wpis: zapis do nagrania, potem przetworzenie."""
        entry = Entry(entry.time, entry.kind, formats.sanitize(entry.payload))
        if self.recorder is not None:
            self.recorder.write(entry)
        self.last_time = entry.time
        if entry.kind == RAW:
            self._handle_raw(entry)
        elif entry.kind == LABEL:
            self._handle_label(entry)
        elif entry.kind == MARK:
            self._handle_mark(entry)
        if self.keep_snapshots:
            self._snapshot = self._build_snapshot()

    def _publish(self, event):
        self.bus.publish(event)

    # ------------------------------------------------------------- wpisy

    def _handle_raw(self, entry):
        line = entry.payload.strip()
        if line.startswith("CSI,"):
            try:
                esp_ms, values, amplitudes = formats.parse_csi_line(line)
            except (ValueError, IndexError) as e:
                self._publish(Event(entry.time, PIPELINE, "parse_error",
                                    {"error": str(e), "line": line}))
                return
            self._handle_frame(Frame(entry.time, self.source_id, esp_ms, values, amplitudes))
        elif line.startswith("RSSI,"):
            rssi = formats.parse_rssi_line(line)
            if rssi is not None:
                self.last_rssi = rssi
        elif line:
            self._publish(Event(entry.time, PIPELINE, "device_log", {"line": line}))

    def _handle_label(self, entry):
        label = entry.payload.strip()
        previous = self.label
        changed = label != previous
        if changed:
            self.label = label
            self.label_time = entry.time
        self._publish(Event(entry.time, PIPELINE, "label", {
            "label": label, "previous": previous, "changed": changed,
            "recorded": self.recorder is not None,
        }))

    def _handle_mark(self, entry):
        name, data = formats.split_mark(entry.payload)
        if name == formats.MARK_CALIBRATION_START:
            self._start_calibration(entry.time)
        elif name == formats.MARK_CALIBRATION_LOADED and self.follow_calibration_entries:
            self._load_calibration_entry(entry.time, data)
        else:
            self._publish(Event(entry.time, RECORDING, "recorded_mark",
                                {"name": name, "data": data}))

    def _handle_frame(self, frame):
        self.n_frames += 1
        self.recent_frames.append(frame)
        lag = self.lag.update(frame.time, frame.esp_ms)
        if lag is not None:
            self._publish(Event(frame.time, PIPELINE, "serial_lag", lag))
        accepted = False
        calibrating = self._run is not None
        if calibrating:
            self._collect(frame)
        else:
            # Detektory bez kalibracji dostaja surowa ramke zawsze, tylko nie w
            # czasie kalibracji (wtedy czlowiek wychodzi z pokoju).
            for det in self.detectors:
                if not det.requires_calibration:
                    for event in det.process(frame):
                        self._publish(event)
        if not calibrating and self.calibrated:
            f = frame
            for flt in self.filters:
                f = flt.apply(f)
                if f is None:
                    break
            if f is not None:
                accepted = True
                for det in self.detectors:
                    if not det.requires_calibration:
                        continue
                    for event in det.process(f):
                        self._publish(event)
        if self._observers:
            obs = Observation(
                frame=frame, label=self.label, label_time=self.label_time,
                calibrating=self._run is not None, accepted=accepted,
                detectors={d.name: d.snapshot() for d in self.detectors})
            for observer in self._observers:
                observer(obs)

    # --------------------------------------------------------- kalibracja

    def _start_calibration(self, t):
        delay, duration = self.calibration_delay_s, self.calibration_s
        data = {"delay_s": delay, "duration_s": duration, "collect_from": t + delay,
                "excluded_until": t + delay + duration,
                "ignored": not self.follow_calibration_entries}
        if self.follow_calibration_entries:
            self._run = _CalibrationRun(started=t, collect_from=t + delay, frames=[])
            self._reset_calibration()
            for det in self.detectors:
                det.begin_calibration()
        self._publish(Event(t, PIPELINE, "calibration_started", data))

    def _reset_calibration(self):
        self.calibrated = False
        self.calibration = None
        for flt in self.filters:
            flt.reset()

    def _collect(self, frame):
        run = self._run
        if frame.time < run.collect_from:
            return  # jeszcze czas na wyjscie z pokoju
        run.frames.append(frame)
        if frame.time - run.collect_from < self.calibration_s:
            return
        self._run = None
        try:
            calibration = self.calibrate_on(run.frames, run.collect_from, frame.time)
        except CALIBRATION_ERRORS as e:
            self._publish(Event(frame.time, PIPELINE, "calibration_failed",
                                {"reason": str(e), "load": False}))
            return
        self._publish(Event(frame.time, PIPELINE, "calibration_finished", {
            "calibration": calibration, "summary": self._describe(),
        }))

    def _calibrated_detectors(self):
        """Detektory wymagajace kalibracji (reszta jej nie dotyczy)."""
        return [d for d in self.detectors if d.requires_calibration]

    def calibrate_on(self, frames, collect_from, end):
        """
        Kalibruje filtry, potem detektory na podanych ramkach (z pustego
        pokoju). Uzywane po zebraniu ramek, a w ocenie takze do kalibracji
        na innym nagraniu.

        Returns:
            slownik w formacie pliku kalibracji

        Raises:
            ValueError (i pokrewne): z tych danych nie da sie skalibrowac;
            wtedy potok zostaje bez kalibracji
        """
        try:
            duration = end - collect_from
            if not frames:
                raise ValueError("Brak pakietow w czasie kalibracji")
            if duration <= 0:
                raise ValueError("Za krotki czas kalibracji")
            ctx = CalibrationContext(collect_from=collect_from, end=end, duration_s=duration,
                                     n_frames=len(frames), rate=len(frames) / duration)
            ctx.min_frames = max((d.min_calibration_frames(ctx) for d in self._calibrated_detectors()),
                                 default=0)
            filter_sections = {}
            current = list(frames)
            for flt in self.filters:
                filter_sections[flt.name] = flt.calibrate(current, ctx)
                current = [g for g in (flt.apply(f) for f in current) if g is not None]
            detector_sections = {}
            for det in self._calibrated_detectors():
                detector_sections[det.name] = det.calibrate(current, ctx)
        except CALIBRATION_ERRORS:
            self._reset_calibration()
            for det in self.detectors:
                det.calibration_failed()
            raise

        self.calibration = {
            "format": formats.CALIBRATION_FORMAT,
            "version": formats.CALIBRATION_VERSION,
            "created": datetime.fromtimestamp(end).isoformat(),
            "context": {"collect_from": collect_from, "end": end, "duration_s": duration,
                        "n_frames": ctx.n_frames, "rate": ctx.rate},
            "filters": filter_sections,
            "detectors": detector_sections,
        }
        self.calibrated = True
        return self.calibration

    def apply_calibration(self, calibration):
        """
        Uzywa gotowej kalibracji (slownik pliku kalibracji) od razu, bez zapisu do
        nagrania. Na zywo uzywac load_calibration() (komenda, trafia do nagrania).
        """
        calibration = formats.normalize_calibration(calibration)
        self._run = None
        try:
            for flt in self.filters:
                flt.load_calibration(calibration["filters"].get(flt.name) or {})
            for det in self._calibrated_detectors():
                section = calibration["detectors"].get(det.name)
                if section is None:
                    raise ValueError(f"kalibracja nie ma sekcji detektora {det.name!r}")
                det.load_calibration(section)
        except (KeyError, TypeError, ValueError) as e:
            self._reset_calibration()
            for det in self.detectors:
                det.calibration_failed()
            if isinstance(e, KeyError):
                raise ValueError(f"w kalibracji brakuje klucza {e}") from e
            raise ValueError(str(e)) from e
        self.calibration = calibration
        self.calibrated = True
        return calibration

    def _load_calibration_entry(self, t, data):
        data = data or {}
        try:
            calibration = self.apply_calibration(data.get("kalibracja"))
        except ValueError as e:
            self._publish(Event(t, PIPELINE, "calibration_failed", {
                "reason": f"Nie udalo sie wczytac kalibracji: {e}", "load": True}))
            return
        self._publish(Event(t, PIPELINE, "calibration_loaded",
                            {"path": data.get("plik"), "calibration": calibration}))

    def _describe(self):
        summary = {}
        for component in itertools.chain(self.filters, self.detectors):
            text = component.describe()
            if text:
                summary[component.name] = text
        return summary

    # ------------------------------------------------------------ migawka

    def _build_snapshot(self):
        run = self._run
        detectors = {}
        for d in self.detectors:
            info = dict(d.snapshot())
            info["history"] = tuple(getattr(d, "history", ()))
            info["calibrated"] = d.calibrated
            detectors[d.name] = info
        n_recent = min(20, len(self.recent_frames))
        recent = tuple(f.amplitudes for f in itertools.islice(
            self.recent_frames, len(self.recent_frames) - n_recent, None))
        return Snapshot(
            time=self.last_time,
            label=self.label,
            recording=self.recorder is not None,
            calibrated=self.calibrated,
            calibration_run=None if run is None else (
                run.started, run.collect_from, run.collect_from + self.calibration_s),
            detectors=detectors,
            recent_amplitudes=recent,
            n_frames=self.n_frames,
            last_rssi=self.last_rssi,
        )
