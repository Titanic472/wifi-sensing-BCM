"""
Wykrywanie gwaltownej zmiany sygnalu ("mozliwy upadek").

UWAGA: to heurystyka "nagla zmiana", NIE zwalidowany klasyfikator upadkow.
Reaguje na kazdy skok sredniej amplitudy CSI (upadek, ale tez przestawiony
mebel, drzwi, ktos nagle wchodzacy w tor sygnalu, skok wzmocnienia AGC).
Nie mamy nagran upadkow, wiec skutecznosci nie zmierzono.

Port starego WiFiSensingLab.analyze_fall_detection (analiza_danych.py):
cecha = srednia amplituda surowych podnosnych niezerowych, linia bazowa =
srednia z ostatnich 50 pakietow, alarm, gdy |cecha - linia_bazowa| > prog.

Poprawki wzgledem starej wersji:
- jedno zdarzenie = jeden alarm: po alarmie obowiazuje czas martwy
  (cooldown_s), liczony z czasu ramek, wiec nie ma lawiny alarmow,
- linia bazowa jest zamrozona, gdy odchylenie trwa i przez cooldown_s po nim
  (stara wersja wchlaniala anomalie do linii bazowej). Gdy odchylenie trwa
  dluzej niz max_freeze_s (nowy stalu poziom, np. przesuniete wyposazenie),
  linia bazowa jest uczona od nowa,
- prog moze byc wzgledny (mode = "relative"), bo bezwzgledny prog zalezy od
  wzmocnienia odbiornika.

Cecha jest liczona z SUROWYCH wartosci (frame.values), a nie z
frame.amplitudes: te sa po filtrach (normalizacja AGC daje srednia ~1 z
konstrukcji), wiec nagly skok sredniej amplitudy by zniknal. Dlatego detektor
nie potrzebuje kalibracji (requires_calibration = False) i dziala na ramkach
bezposrednio z zrodla, niezaleznie od lancucha filtrow.
Nie dziala w czasie trwajacej kalibracji (wtedy czlowiek wychodzi z pokoju,
co wygladaloby jak "upadek"); po jej zakonczeniu uczy sie linii bazowej od nowa.

Domyslny tryb "relative": prog = max(sigma_k * std, min_fraction * |linia|).
Szum AGC zmienia amplitude pakietu o kilkanascie procent, co przy progu
bezwzglednym 3.0 dawaloby falszywe alarmy zaleznie od wzmocnienia; prog
wzgledny skaluje sie z poziomem sygnalu. Tryb "absolute" (prog = threshold,
domyslnie 3.0 jak w oryginale) zostaje dla porownan.
"""

from __future__ import annotations

from collections import deque

import numpy as np

from ..model import Event
from .base import Detector, register_detector

MODES = ("relative", "absolute")


def mean_raw_amplitude(values):
    """Srednia amplituda niezerowych podnosnych z surowych par int8; None, gdy brak."""
    v = np.asarray(values, dtype=float)
    pairs = v[: len(v) // 2 * 2].reshape(-1, 2)
    amp = np.sqrt((pairs ** 2).sum(axis=1))
    active = amp[amp > 0]
    return float(active.mean()) if active.size else None


@register_detector
class FallDetector(Detector):
    """Nagla zmiana sredniej amplitudy wzgledem ruchomej linii bazowej."""

    name = "fall"
    requires_calibration = False

    def __init__(self, mode="relative", threshold=3.0, sigma_k=5.0, min_fraction=0.25,
                 baseline_frames=50, min_frames=10, confirm_frames=2, cooldown_s=5.0,
                 max_freeze_s=30.0):
        """
        Args:
            mode: "relative" (prog z odchylenia i poziomu linii) albo "absolute"
            threshold: prog bezwzgledny (tylko mode="absolute"), jak w oryginale
            sigma_k: mnoznik odchylenia standardowego linii bazowej (relative)
            min_fraction: dolna granica progu jako ulamek linii bazowej (relative)
            baseline_frames: ile ostatnich pakietow tworzy linie bazowa
            min_frames: ile pakietow linii bazowej trzeba przed detekcja
            confirm_frames: ile kolejnych pakietow powyzej progu daje alarm
            cooldown_s: czas martwy po alarmie i po ustaniu odchylenia (s)
            max_freeze_s: po tylu s trwalego odchylenia linia bazowa uczy sie od nowa
        """
        if mode not in MODES:
            raise ValueError(f"fall.mode musi byc jednym z: {', '.join(MODES)}")
        self.mode = mode
        self.threshold = float(threshold)
        self.sigma_k = float(sigma_k)
        self.min_fraction = float(min_fraction)
        self.baseline_frames = int(baseline_frames)
        self.min_frames = max(2, min(int(min_frames), self.baseline_frames))
        self.confirm_frames = max(1, int(confirm_frames))
        self.cooldown_s = float(cooldown_s)
        self.max_freeze_s = float(max_freeze_s)
        self.n_events = 0
        self._reset()

    def _reset(self):
        self._baseline = deque(maxlen=self.baseline_frames)
        self._above = 0              # kolejne pakiety powyzej progu
        self._hold_until = None      # do kiedy linia zamrozona / brak nowych alarmow
        self._freeze_start = None
        self._last_event = None
        self._last = {"mean_amplitude": 0.0, "baseline": 0.0, "deviation": 0.0,
                      "threshold": 0.0, "score": 0.0}

    def params(self):
        return {
            "mode": self.mode, "threshold": self.threshold, "sigma_k": self.sigma_k,
            "min_fraction": self.min_fraction, "baseline_frames": self.baseline_frames,
            "min_frames": self.min_frames, "confirm_frames": self.confirm_frames,
            "cooldown_s": self.cooldown_s, "max_freeze_s": self.max_freeze_s,
        }

    @property
    def calibrated(self):
        return True

    def begin_calibration(self):
        self._reset()

    def load_calibration(self, data):
        pass

    def describe(self):
        return f"bez kalibracji, tryb {self.mode}, cooldown {self.cooldown_s:g} s"

    def _threshold(self, baseline, std):
        if self.mode == "absolute":
            return self.threshold
        return max(self.sigma_k * std, self.min_fraction * abs(baseline))

    def process(self, frame):
        x = mean_raw_amplitude(frame.values)
        if x is None:
            return []
        t = frame.time
        if len(self._baseline) < self.min_frames:
            self._baseline.append(x)
            self._last["mean_amplitude"] = x
            return []

        b = np.fromiter(self._baseline, dtype=float, count=len(self._baseline))
        baseline = float(b.mean())
        threshold = self._threshold(baseline, float(b.std()))
        deviation = abs(x - baseline)
        exceeded = deviation > threshold
        self._last = {"mean_amplitude": x, "baseline": baseline, "deviation": deviation,
                      "threshold": threshold, "score": deviation / threshold if threshold > 0 else 0.0}

        events = []
        if exceeded:
            self._above += 1
            if self._freeze_start is None:
                self._freeze_start = t
            # Epizod = odchylenie wraz z cooldownem po nim (od _freeze_start do
            # zwolnienia blokady); jeden epizod = jeden alarm.
            if self._above >= self.confirm_frames and self._last_event != self._freeze_start:
                self._last_event = self._freeze_start
                self.n_events += 1
                events.append(Event(t, self.name, "fall", {
                    "deviation": deviation, "baseline": baseline, "threshold": threshold,
                    "mean_amplitude": x, "mode": self.mode, "window": 10,
                }))
            self._hold_until = t + self.cooldown_s
            if t - self._freeze_start > self.max_freeze_s:
                self._baseline.clear()   # nowy stalu poziom: ucz linie od nowa
                self._above = 0
                self._freeze_start = None
                self._hold_until = None
            return events

        self._above = 0
        if self._hold_until is not None and t < self._hold_until:
            return []           # po odchyleniu linia dalej zamrozona
        self._hold_until = None
        self._freeze_start = None
        self._baseline.append(x)
        return []

    def snapshot(self):
        s = dict(self._last)
        s["frozen"] = self._hold_until is not None
        s["events"] = self.n_events
        return s
