"""
Most miedzy potokiem wifi_sensing a przegladarka.

Zbiera dane z potoku bez zmieniania backendu:
- obserwator ramek (pipeline.add_observer): czas, wyniki detektora, surowe amplitudy,
- odbiorca szyny zdarzen (pipeline.bus.subscribe): wpisy do logu,
- migawka potoku (pipeline.snapshot): kalibracja, nagrywanie, etykieta, RSSI.

`observe` i `on_event` sa wolane z watku przetwarzania, wiec robia tylko
dopisanie do ograniczonego bufora. Wiadomosci JSON buduje watek nadawcy
(`init_message`, `next_update`).
"""

from __future__ import annotations

import base64
import itertools
import math
import threading
from collections import deque

import numpy as np

from wifi_sensing.events import is_alarm
from wifi_sensing.gui import calibration_progress
from wifi_sensing.model import LABEL_KEYS, State

DETECTOR = "presence"

# Kody stanow w wiadomosciach = cyfry klawiszy etykiet (0 pusto, 1 ruch, 2 bez ruchu)
STATE_CODES = {value: int(key) for key, value in LABEL_KEYS.items()}
STATE_NAMES = {
    State.EMPTY.value: "Pusto",
    State.MOTION.value: "Ruch",
    State.STATIC.value: "Bez ruchu",
}


def _num(value, digits=3):
    """Liczba do JSON: zaokraglona, None zamiast NaN/inf/braku."""
    if value is None:
        return None
    try:
        value = float(value)
    except (TypeError, ValueError):
        return None
    if not math.isfinite(value):
        return None
    return round(value, digits)


def encode_amplitudes(amplitudes):
    """Amplitudy -> base64 z uint8 (amplituda z int8 I/Q miesci sie w 0..181)."""
    a = np.asarray(amplitudes, dtype=float)
    if a.size == 0:
        return ""
    a = np.nan_to_num(a, nan=0.0, posinf=255.0, neginf=0.0)
    return base64.b64encode(np.clip(np.rint(a), 0, 255).astype(np.uint8).tobytes()).decode("ascii")


def pretty_state(value):
    return STATE_NAMES.get(value, str(value))


def describe_event(event):
    """Zdarzenie szyny -> (poziom, tekst) do logu albo None (pomijane)."""
    d = event.data or {}
    kind = event.kind
    if kind == "state_change":
        text = (f"{pretty_state(d.get('previous'))} → {pretty_state(d.get('state'))} "
                f"(ruch {_fmt(d.get('motion_score'))}× progu, "
                f"odchylenie {_fmt(d.get('deviation_score'))}× progu)")
        if is_alarm(event):
            return "alarm", "Alarm: wykryto obecność. " + text
        return "state", text
    if kind == "calibration_started":
        if d.get("ignored"):
            return None
        return "calib", (f"Kalibracja: opuść pomieszczenie. Za {_fmt(d.get('delay_s'), 0)} s "
                         f"zacznie się {_fmt(d.get('duration_s'), 0)}-sekundowy pomiar "
                         "pustego pokoju.")
    if kind == "calibration_finished":
        calibration = d.get("calibration") or {}
        ctx = calibration.get("context", {}) if isinstance(calibration, dict) else {}
        text = (f"Kalibracja zakończona: {ctx.get('n_frames', '?')} pakietów, "
                f"{_fmt(ctx.get('rate'), 1)} pakietów/s. Wykrywanie aktywne.")
        if d.get("file"):
            text += f" Zapisano: {d['file']}"
        return "ok", text
    if kind == "calibration_failed":
        return "error", f"Kalibracja nieudana: {d.get('reason')}. Naciśnij K, aby spróbować ponownie."
    if kind == "calibration_loaded":
        return "ok", f"Wczytano kalibrację: {d.get('path')}"
    if kind == "label":
        text = f"Etykieta: {pretty_state(d.get('label'))}"
        if not d.get("recorded"):
            text += " (nagrywanie wyłączone, nie zostanie zapisana)"
        elif not d.get("changed", True):
            text += " (bez zmiany)"
        return "label", text
    if kind == "serial_lag":
        if d.get("active"):
            return "warn", (f"Program nie nadąża za odbiornikiem: dane spóźnione o "
                            f"{_fmt(d.get('lag_s'), 1)} s względem ESP32.")
        return "ok", f"Opóźnienie odbioru wróciło do normy ({_fmt(d.get('lag_s'), 1)} s)."
    if kind == "parse_error":
        return "warn", f"Błąd parsowania CSI: {d.get('error')}"
    if kind == "device_log":
        return "device", f"ESP32: {d.get('line')}"
    return None


def _fmt(value, digits=2):
    value = _num(value, digits)
    return "?" if value is None else f"{value:.{digits}f}"


class Bridge:
    """
    Bufory danych dla panelu i budowa wiadomosci.

    Args:
        pipeline: potok wifi_sensing (albo atrapa z `snapshot` i `clock()`)
        is_running: funkcja -> czy zrodlo jeszcze dziala (None = zawsze True)
        source_id: opis zrodla w panelu
        window_s: ile sekund historii dostaje nowy klient
    """

    def __init__(self, pipeline, *, is_running=None, source_id="", detector=DETECTOR,
                 window_s=30.0, max_frames=6000, max_events=400, init_events=120):
        self.pipeline = pipeline
        self.is_running = is_running or (lambda: True)
        self.source_id = source_id
        self.detector = detector
        self.window_s = float(window_s)
        self.init_events = init_events

        self._lock = threading.Lock()
        self._frames = deque(maxlen=max_frames)   # (seq, t, accepted, motion, deviation, state, amps)
        self._events = deque(maxlen=max_events)   # (seq, t, kind, level, text)
        self._frame_seq = 0
        self._event_seq = 0
        self._lag_s = None          # ostatnie zgloszone opoznienie odbioru (zdarzenie serial_lag)
        self._lag_active = False    # True = ostrzezenie trwa

        # Stan nadawcy (uzywany tylko przez watek nadawcy)
        self._sent_frame = 0
        self._sent_event = 0
        self._last_status = None
        self._rate_times = deque()

    # ------------------------------------------------ watek przetwarzania

    def observe(self, obs):
        """Obserwator ramek potoku: tylko dopisanie do bufora."""
        info = obs.detectors.get(self.detector, {})
        frame = obs.frame
        with self._lock:
            self._frame_seq += 1
            self._frames.append((
                self._frame_seq, frame.time, obs.accepted,
                info.get("motion_score"), info.get("deviation_score"), info.get("state"),
                frame.amplitudes,
            ))

    def on_event(self, event):
        """Odbiorca szyny zdarzen: wpis do logu (bez I/O)."""
        if event.kind == "serial_lag":
            self._lag_s = (event.data or {}).get("lag_s")
            self._lag_active = bool((event.data or {}).get("active"))
        described = describe_event(event)
        if described is None:
            return
        level, text = described
        with self._lock:
            self._event_seq += 1
            self._events.append((self._event_seq, event.time, event.kind, level, text))

    # ------------------------------------------------------ watek nadawcy

    def init_message(self):
        """Pelny stan dla nowego klienta: ostatnie `window_s` s ramek i ostatnie zdarzenia."""
        with self._lock:
            frames = []
            if self._frames:
                t_end = self._frames[-1][1]
                for row in reversed(self._frames):
                    if row[1] < t_end - self.window_s:
                        break
                    frames.append(row)
                frames.reverse()
            events = list(itertools.islice(
                reversed(self._events), self.init_events))[::-1]
        return {
            "type": "init",
            "config": {
                "window_s": self.window_s,
                "detector": self.detector,
                "label_keys": dict(LABEL_KEYS),
                "states": {str(code): value for value, code in STATE_CODES.items()},
            },
            "frames": [self._encode_frame(row) for row in frames],
            "events": [self._encode_event(row) for row in events],
            "status": self.status(),
        }

    def next_update(self):
        """
        Przyrost od poprzedniego wywolania: nowe ramki, nowe zdarzenia i status,
        gdy sie zmienil. None = nic nowego. Wolac tylko z jednego watku.
        """
        with self._lock:
            n_frames = self._frame_seq - self._sent_frame
            frames = list(itertools.islice(reversed(self._frames), min(n_frames, len(self._frames))))
            frames.reverse()
            n_events = self._event_seq - self._sent_event
            events = list(itertools.islice(reversed(self._events), min(n_events, len(self._events))))
            events.reverse()
            self._sent_frame = self._frame_seq
            self._sent_event = self._event_seq

        for row in frames:
            self._note_rate(row[1])
        status = self.status()
        status_changed = status != self._last_status
        self._last_status = status
        if not frames and not events and not status_changed:
            return None
        message = {"type": "tick"}
        if frames:
            message["frames"] = [self._encode_frame(row) for row in frames]
        if events:
            message["events"] = [self._encode_event(row) for row in events]
        if status_changed:
            message["status"] = status
        return message

    def status(self):
        """Stan panelu z migawki potoku (czas zawsze z backendu)."""
        snap = getattr(self.pipeline, "snapshot", None)
        now = self.pipeline.clock()
        calibration = None
        progress = calibration_progress(snap, now)
        if progress is not None:
            phase, remaining = progress
            started, collect_from, ends_at = snap.calibration_run
            if phase == "czekam":
                total = collect_from - started
                done = now - started
            else:
                total = ends_at - collect_from
                done = now - collect_from
            fraction = 1.0 if total <= 0 else min(1.0, max(0.0, done / total))
            calibration = {"phase": phase, "remaining": round(remaining),
                           "progress": round(fraction, 3)}
        info = {} if snap is None else snap.detectors.get(self.detector, {})
        return {
            "source": self.source_id,
            "running": bool(self.is_running()),
            "has_data": snap is not None and snap.n_frames > 0,
            "calibrated": bool(snap is not None and snap.calibrated),
            "calibration": calibration,
            "recording": bool(snap is not None and snap.recording),
            "label": None if snap is None else snap.label,
            "state": info.get("state"),
            "motion": _num(info.get("motion_score"), 2),
            "deviation": _num(info.get("deviation_score"), 2),
            "rssi": None if snap is None else snap.last_rssi,
            "n_frames": 0 if snap is None else snap.n_frames,
            "pps": self._rate(),
            "lag_s": _num(self._lag_s, 1),
            "lag_active": self._lag_active,
        }

    # --------------------------------------------------------- pomocnicze

    def _note_rate(self, t, span_s=2.0):
        times = self._rate_times
        times.append(t)
        while times and times[0] < t - span_s:
            times.popleft()

    def _rate(self):
        times = self._rate_times
        if len(times) < 2 or times[-1] <= times[0]:
            return None
        return round((len(times) - 1) / (times[-1] - times[0]), 1)

    @staticmethod
    def _encode_frame(row):
        seq, t, accepted, motion, deviation, state, amps = row
        return [
            seq,
            round(float(t), 3),
            _num(motion) if accepted else None,
            _num(deviation) if accepted else None,
            STATE_CODES.get(state),
            encode_amplitudes(amps),
        ]

    @staticmethod
    def _encode_event(row):
        seq, t, kind, level, text = row
        return {"seq": seq, "t": round(float(t), 3), "kind": kind, "level": level, "text": text}
