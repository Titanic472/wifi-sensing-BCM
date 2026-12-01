"""
Szyna zdarzen i odbiorcy.

Potok, filtry i detektory tylko zwracaja zdarzenia (Event). Wszystko, co
robi I/O, jest odbiorca szyny: konsola, pliki JSON w zdarzenia/, alarm,
latarka telefonu, znaczniki w nagraniu, zapis kalibracji w kalibracje/,
a do oceny Trace.
Odbiorcy dzialaja w watku przetwarzania, w kolejnosci subskrypcji.

Zdarzenia potoku (sender "pipeline"):
    label                 {"label", "previous", "changed", "recorded"}
    calibration_started   {"delay_s", "duration_s", "collect_from", "excluded_until", "ignored"}
    calibration_finished  {"calibration": slownik pliku kalibracji, "summary": {nazwa: opis}}
                          (CalibrationFileSink dopisuje "file")
    calibration_failed    {"reason", "load": bool}
    calibration_loaded    {"path", "calibration"}
    parse_error           {"error", "line"}
    device_log            {"line"}
    serial_lag            {"lag_s", "active"} - program nie nadaza za odbiornikiem
                          (active=True) albo opoznienie wrocilo do normy (False)
Zdarzenia z odtwarzanego nagrania (sender "recording"):
    recorded_mark         {"name", "data"} - znaczniki wyjsciowe z przebiegu na zywo
Zdarzenia detektora obecnosci (sender "presence"):
    state_change          {"previous", "state", "motion_score", "deviation_score", "window"}
"""

from __future__ import annotations

import json
import sys
from datetime import datetime
from pathlib import Path

import numpy as np

from . import formats
from .model import PRESENCE_STATES, State

PIPELINE = "pipeline"
RECORDING = "recording"

# Nazwa detektora w komunikatach konsoli
CONSOLE_TAGS = {"presence": "OBECNOSC"}

PRESENCE_VALUES = frozenset(s.value for s in PRESENCE_STATES)


class EventBus:
    """
    Rozsyla zdarzenia do odbiorcow (wywolywalnych obiektow).

    strict=True: wyjatek odbiorcy przerywa przetwarzanie (testy, ocena).
    strict=False: wyjatek jest wypisywany, a reszta dziala dalej (na zywo).
    """

    def __init__(self, strict=True, log=None):
        self.strict = strict
        self._log = log or (lambda msg: print(msg, file=sys.stderr))
        self._sinks = []

    def subscribe(self, sink, kinds=None):
        self._sinks.append((sink, None if kinds is None else frozenset(kinds)))
        return sink

    def publish(self, event):
        for sink, kinds in self._sinks:
            if kinds is not None and event.kind not in kinds:
                continue
            if self.strict:
                sink(event)
                continue
            try:
                sink(event)
            except Exception as e:  # noqa: BLE001 - na zywo jeden odbiorca nie moze zatrzymac reszty
                self._log(f"[BLAD] {type(sink).__name__}: {e}")


# ------------------------------------------------------------ pomocnicze

def clock_text(t):
    return datetime.fromtimestamp(t).strftime("%H:%M:%S")


def file_stamp(t, ms=False):
    stamp = datetime.fromtimestamp(t).strftime("%Y%m%d_%H%M%S_%f" if ms else "%Y%m%d_%H%M%S")
    return stamp[:-3] if ms else stamp


def is_alarm(event):
    """Przejscie z PUSTO do obecnosci = alarm."""
    if event.kind != "state_change":
        return False
    return (event.data.get("previous") == State.EMPTY.value
            and event.data.get("state") in PRESENCE_VALUES)


def state_message(event):
    d = event.data
    return (f"{d['previous']} -> {d['state']} "
            f"(ruch {d['motion_score']:.2f}x progu, "
            f"odchylenie {d['deviation_score']:.2f}x progu)")


# --------------------------------------------------------------- odbiorcy

class ConsoleSink:
    """Komunikaty w konsoli. `observe` podlacza sie jako obserwator ramek."""

    def __init__(self, log=print, stats_every=100):
        self.log = log
        self.stats_every = stats_every
        self._first_frame_time = None
        self._frames = 0

    def __call__(self, event):
        handler = getattr(self, "_on_" + event.kind, None)
        if handler is not None:
            handler(event)

    def _on_calibration_started(self, e):
        if e.data.get("ignored"):
            return
        self.log(f"[KALIBRACJA] Opusc pomieszczenie! Za {e.data['delay_s']:.0f} s "
                 f"rozpocznie sie {e.data['duration_s']:.0f}-sekundowy pomiar pustego pokoju")

    def _on_calibration_finished(self, e):
        ctx = e.data["calibration"].get("context", {})
        self.log(f"[KALIBRACJA] Zakonczona: {ctx.get('n_frames')} pakietow, "
                 f"{ctx.get('rate', 0.0):.1f} pakietow/s")
        for name, text in e.data.get("summary", {}).items():
            self.log(f"[KALIBRACJA] {name}: {text}")
        if e.data.get("file"):
            self.log(f"[KALIBRACJA] Zapisano w {e.data['file']}")
        self.log("[KALIBRACJA] Wykrywanie aktywne")

    def _on_calibration_failed(self, e):
        self.log(f"[BLAD KALIBRACJI] {e.data['reason']}")
        self.log("Nacisnij 'k' w oknie wykresow, aby sprobowac ponownie")

    def _on_calibration_loaded(self, e):
        self.log(f"[KALIBRACJA] Wczytano {e.data.get('path')}")

    def _on_label(self, e):
        if e.data.get("recorded"):
            unchanged = "" if e.data.get("changed", True) else " (bez zmiany)"
            self.log(f"[ETYKIETA {clock_text(e.time)}] {e.data['label']}{unchanged}")
        else:
            self.log(f"[ETYKIETA] {e.data['label']} (nagrywanie wylaczone - nie zostanie zapisana)")

    def _on_state_change(self, e):
        if is_alarm(e):
            return  # wypisuje AlarmSink
        tag = CONSOLE_TAGS.get(e.sender, e.sender.upper())
        self.log(f"[{tag} {clock_text(e.time)}] {state_message(e)}")

    def _on_parse_error(self, e):
        self.log(f"[UWAGA] Blad parsowania CSI: {e.data['error']}, linia: {e.data['line'][:50]}...")

    def _on_device_log(self, e):
        self.log(f"[ESP32] {e.data['line']}")

    def _on_serial_lag(self, e):
        if e.data["active"]:
            self.log(f"[UWAGA] Program nie nadaza za odbiornikiem: dane sa spoznione "
                     f"o {e.data['lag_s']:.1f} s wzgledem ESP32, wiec stan i etykiety "
                     f"sa przesuniete w czasie. Odciaz komputer (np. --no-gui).")
        else:
            self.log(f"[OK] Opoznienie odbioru wrocilo do normy ({e.data['lag_s']:.1f} s)")

    def observe(self, obs):
        """Pierwsza ramka i statystyka co `stats_every` ramek."""
        self._frames += 1
        if self._first_frame_time is None:
            self._first_frame_time = obs.time
            self.log(f"[OK] Odebrano pierwszy pakiet CSI (czas ESP32: {obs.frame.esp_ms} ms, "
                     f"podnosnych: {len(obs.frame.amplitudes)})")
        elif self._frames % self.stats_every == 0:
            elapsed = obs.time - self._first_frame_time
            rate = self._frames / elapsed if elapsed > 0 else 0.0
            self.log(f"[STAT] Odebrano {self._frames} pakietow, predkosc: {rate:.1f} pakietow/s")


class AlarmSink:
    """
    Alarm przy przejsciu z PUSTO do obecnosci. Tu mozna dodac SMS,
    powiadomienia push albo bota Telegram (jako osobny odbiorca).
    """

    def __init__(self, log=print):
        self.log = log

    def __call__(self, event):
        if is_alarm(event):
            self.log(f"[ALARM {clock_text(event.time)}] Wykryto obecnosc w pomieszczeniu! "
                     f"{state_message(event)}")


class TorchSink:
    """
    Latarka telefonu (visualisations/phone_torch.py) albo inny cel z atrybutem
    `anybody_here`: True tylko przy obecnosci (OBECNOSC_RUCH, OBECNOSC_BEZ_RUCHU),
    False przy PUSTO, w czasie kalibracji i bez kalibracji.
    """

    # Te zdarzenia zmieniaja stan detektora bez state_change: po nich jest
    # KALIBRACJA, BRAK_KALIBRACJI albo PUSTO
    CALIBRATION_KINDS = frozenset({"calibration_started", "calibration_finished",
                                   "calibration_failed", "calibration_loaded"})

    def __init__(self, target, detector="presence"):
        self.target = target
        self.detector = detector

    def __call__(self, event):
        if event.kind == "state_change" and event.sender == self.detector:
            self.target.anybody_here = event.data.get("state") in PRESENCE_VALUES
        elif event.kind in self.CALIBRATION_KINDS and not event.data.get("ignored"):
            self.target.anybody_here = False


class JsonEventSink:
    """
    Zapisuje zdarzenia detektorow do zdarzenia/event_<typ>_<czas>.json razem
    z ostatnimi ramkami (okno detektora). `frames` to obiekt z atrybutami
    `recent_frames` i `label` (potok).
    """

    def __init__(self, events_dir, frames, log=print, kinds=("state_change",)):
        self.events_dir = Path(events_dir)
        self.frames = frames
        self.log = log
        self.kinds = frozenset(kinds)

    def __call__(self, event):
        if event.kind not in self.kinds or event.sender in (PIPELINE, RECORDING):
            return
        d = event.data
        if event.sender == "presence" and event.kind == "state_change":
            event_type = f"obecnosc_{d['state'].lower()}"
            extra = {
                "previous_state": d["previous"],
                "state": d["state"],
                "motion_score": d["motion_score"],
                "deviation_score": d["deviation_score"],
            }
        else:
            event_type = f"{event.sender}_{event.kind}"
            extra = {"sender": event.sender, "kind": event.kind, "details": d}
        window = int(d.get("window") or 10)
        recent = list(self.frames.recent_frames)[-window:]

        record = {
            "event_type": event_type,
            "saved_at": datetime.now().isoformat(),
            "time": event.time,
            **extra,
            "label": self.frames.label,
            "data": [_frame_record(f) for f in recent],
        }
        self.events_dir.mkdir(parents=True, exist_ok=True)
        path = self.events_dir / f"event_{event_type}_{file_stamp(event.time, ms=True)}.json"
        with open(path, "w", encoding="utf-8") as f:
            json.dump(record, f, indent=2)
        self.log(f"[ZAPIS] Dane zdarzenia zapisano w {path}")


def _frame_record(frame):
    active = frame.amplitudes[frame.amplitudes > 0]
    return {
        "timestamp": frame.esp_ms,
        "csi_raw": frame.values.tolist(),
        "amplitudes": frame.amplitudes.tolist(),
        "mean_amplitude": float(np.mean(active)) if active.size > 0 else 0.0,
        "received_at": datetime.fromtimestamp(frame.time).isoformat(),
    }


class CalibrationFileSink:
    """Zapisuje kazda zakonczona kalibracje do kalibracje/kalibracja_<czas>.json."""

    def __init__(self, calibration_dir):
        self.calibration_dir = Path(calibration_dir)

    def __call__(self, event):
        if event.kind != "calibration_finished":
            return
        path = self.calibration_dir / f"kalibracja_{file_stamp(event.time)}.json"
        formats.write_calibration(path, event.data["calibration"])
        event.data["file"] = str(path)


class RecordingMarkSink:
    """
    Zapisuje do nagrania znaczniki wyjsciowe: KALIBRACJA_KONIEC,
    KALIBRACJA_BLAD, STAN (detektor obecnosci) i ZDARZENIE (inne detektory).
    Subskrybowac PO CalibrationFileSink (potrzebuje sciezki pliku).
    """

    def __init__(self, recorder=None):
        self.recorder = recorder

    def __call__(self, event):
        rec = self.recorder
        if rec is None or event.sender == RECORDING:
            return
        d = event.data
        if event.kind == "calibration_finished":
            cal = d["calibration"]
            presence = cal["detectors"].get("presence", {})
            rec.mark(formats.MARK_CALIBRATION_END, {
                "plik": d.get("file"),
                "prog_ruchu": presence.get("motion_threshold"),
                "prog_odchylenia": presence.get("deviation_threshold"),
                "okno": presence.get("window"),
                "pakiety_na_s": cal["context"]["rate"],
            }, time=event.time)
        elif event.kind == "calibration_failed":
            rec.mark(formats.MARK_CALIBRATION_ERROR, {"opis": d["reason"]}, time=event.time)
        elif event.sender == "presence" and event.kind == "state_change":
            rec.mark(formats.MARK_STATE, {
                "poprzedni": d["previous"],
                "stan": d["state"],
                "wynik_ruchu": d["motion_score"],
                "wynik_odchylenia": d["deviation_score"],
            }, time=event.time)
        elif event.sender != PIPELINE:
            rec.mark(formats.MARK_EVENT, {"nadawca": event.sender, "typ": event.kind,
                                          "dane": d}, time=event.time)


class Trace:
    """
    Zbiera przebieg potoku do oceny i testow: obserwacje po kazdej ramce
    i najwazniejsze zdarzenia. Podlaczenie: Trace().attach(pipeline).

    samples                (t, etykieta, czas_zmiany_etykiety, stan, wynik_ruchu,
                            wynik_odchylenia) dla detektora `detector`, po kazdej ramce CSI
    label_changes          (t, etykieta) - tylko faktyczne zmiany
    transitions            (t, poprzedni, nowy) - zmiany stanu detektora `detector`
    calibration_intervals  (t_znacznika, t_znacznika + opoznienie + pomiar)
    calibrations           slowniki kalibracji (format pliku kalibracji)
    calibration_errors     opisy bledow kalibracji
    recorded_marks         (t, nazwa, dane) - znaczniki wyjsciowe z odtwarzanego nagrania
    """

    def __init__(self, detector="presence"):
        self.detector = detector
        self.samples = []
        self.label_changes = []
        self.transitions = []
        self.calibration_intervals = []
        self.calibrations = []
        self.calibration_errors = []
        self.recorded_marks = []

    def attach(self, pipeline):
        pipeline.bus.subscribe(self)
        pipeline.add_observer(self.observe)
        return self

    def __call__(self, event):
        d = event.data
        if event.kind == "label":
            if d["changed"]:
                self.label_changes.append((event.time, d["label"]))
        elif event.kind == "calibration_started":
            self.calibration_intervals.append((event.time, d["excluded_until"]))
        elif event.kind == "calibration_finished":
            self.calibrations.append(d["calibration"])
        elif event.kind == "calibration_failed":
            self.calibration_errors.append(d["reason"])
        elif event.kind == "recorded_mark":
            self.recorded_marks.append((event.time, d["name"], d["data"]))
        elif event.kind == "state_change" and event.sender == self.detector:
            self.transitions.append((event.time, d["previous"], d["state"]))

    def observe(self, obs):
        s = obs.detectors.get(self.detector, {})
        self.samples.append((obs.time, obs.label, obs.label_time, s.get("state"),
                             s.get("motion_score"), s.get("deviation_score")))

    @property
    def live_transitions(self):
        """Zmiany stanu zapisane na zywo (znaczniki STAN w nagraniu)."""
        return [(t, d["poprzedni"], d["stan"]) for t, name, d in self.recorded_marks
                if name == formats.MARK_STATE and d]
