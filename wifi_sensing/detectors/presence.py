"""
Wykrywanie obecnosci czlowieka na podstawie amplitud CSI.

Detektor dostaje ramki juz po filtrach (maska podnosnych i normalizacja AGC,
patrz filters.py), czyli znormalizowane amplitudy aktywnych podnosnych.

Idea:
1. Kalibracja na pustym pomieszczeniu: "odcisk" pustego pokoju, czyli
   srednia i odchylenie amplitudy na kazdej podnosnej, oraz rozklad cech,
   gdy nikogo nie ma. Z niego wyznaczamy progi.
2. Na przesuwajacym sie oknie (domyslnie ok. 1 s pakietow) liczymy:
   - ruch: jak bardzo amplitudy zmieniaja sie w czasie wewnatrz okna
     (odporne odchylenie, MAD, zeby pojedynczy znieksztalcony pakiet nie
     udawal ruchu przez cale okno),
   - odchylenie od pustego pokoju: jak bardzo sredni profil amplitud w oknie
     rozni sie od profilu z kalibracji (czlowiek stojacy bez ruchu zmienia
     rozklad odbic).
3. Ruch powyzej progu -> OBECNOSC_RUCH, w przeciwnym razie odchylenie
   powyzej progu -> OBECNOSC_BEZ_RUCHU, w przeciwnym razie PUSTO. Zmiana stanu
   wymaga kilku potwierdzen z rzedu (histereza).
"""

from __future__ import annotations

from collections import deque
from dataclasses import dataclass

import numpy as np

from ..model import Event, State
from .base import Detector, register_detector

# Minimalne odchylenie na podnosnej (w jednostkach znormalizowanych, gdzie
# srednia amplituda pola LTF w pakiecie = 1). Chroni przed dzieleniem przez ~0.
MIN_STD = 1e-3
# Najmniejszy dopuszczalny prog
MIN_THRESHOLD = 1e-6
# MAD * ta stala = odchylenie standardowe dla rozkladu normalnego
MAD_TO_STD = 1.4826


def robust_spread(window):
    """
    Odporne odchylenie w czasie na kazdej podnosnej: MAD * 1.4826.

    W przeciwienstwie do odchylenia standardowego jeden odstajacy pakiet
    w oknie prawie go nie zmienia, a ciagla zmiana (ruch) zmienia tak samo.
    """
    median = np.median(window, axis=0)
    return MAD_TO_STD * np.median(np.abs(window - median), axis=0)


def compute_features(window, profile, std):
    """
    Cechy jednego okna.

    Args:
        window: macierz (pakiety x podnosne) znormalizowanych amplitud
        profile: srednia amplituda na podnosnej w pustym pokoju
        std: odchylenie standardowe na podnosnej w pustym pokoju

    Returns:
        (ruch, odchylenie_profilu)
    """
    motion = float(np.mean(robust_spread(window)))
    deviation = float(np.mean(np.abs(window.mean(axis=0) - profile) / std))
    return motion, deviation


@dataclass
class PresenceCalibration:
    window: int                 # liczba pakietow w oknie analizy
    step: int                   # co ile pakietow liczymy cechy
    profile: np.ndarray         # srednia znormalizowana amplituda
    std: np.ndarray             # odchylenie standardowe
    motion_threshold: float
    deviation_threshold: float
    packets_per_s: float
    n_frames: int               # ile ramek weszlo do kalibracji

    def to_dict(self):
        return {
            "window": self.window,
            "step": self.step,
            "profile": self.profile.tolist(),
            "std": self.std.tolist(),
            "motion_threshold": self.motion_threshold,
            "deviation_threshold": self.deviation_threshold,
            "packets_per_s": self.packets_per_s,
            "n_frames": self.n_frames,
        }

    @classmethod
    def from_dict(cls, d):
        profile = np.array(d["profile"], dtype=float)
        std = np.array(d["std"], dtype=float)
        if profile.shape != std.shape:
            raise ValueError("profil i odchylenie maja rozne dlugosci")
        return cls(
            window=int(d["window"]),
            step=int(d["step"]),
            profile=profile,
            std=std,
            motion_threshold=float(d["motion_threshold"]),
            deviation_threshold=float(d["deviation_threshold"]),
            packets_per_s=float(d["packets_per_s"]),
            n_frames=int(d["n_frames"]),
        )


@register_detector
class PresenceDetector(Detector):
    """Detektor obecnosci: PUSTO / OBECNOSC_RUCH / OBECNOSC_BEZ_RUCHU."""

    name = "presence"

    def __init__(self, window_s=1.0, margin=1.5, percentile=99.0, confirmations=3,
                 history_len=400):
        """
        Args:
            window_s: dlugosc okna analizy w sekundach
            margin: mnoznik progu ponad wartosci z pustego pokoju
            percentile: ktory percentyl cech z kalibracji przyjac za "szum"
            confirmations: ile ocen z rzedu musi wskazac nowy stan
            history_len: ile ocen pamietac do wykresow
        """
        self.window_s = float(window_s)
        self.margin = float(margin)
        self.percentile = float(percentile)
        self.confirmations = int(confirmations)

        self.calibration = None
        self.state = State.NO_CALIBRATION
        self.motion_score = 0.0       # ruch / prog_ruchu
        self.deviation_score = 0.0    # odchylenie / prog_odchylenia
        # (czas, wynik_ruchu, wynik_odchylenia, stan) - do wykresow
        self.history = deque(maxlen=history_len)
        self._reset_window()

    def _reset_window(self):
        self._window = deque()
        self._since_eval = 0
        self._candidate = None
        self._candidate_count = 0

    def params(self):
        return {
            "window_s": self.window_s,
            "margin": self.margin,
            "percentile": self.percentile,
            "confirmations": self.confirmations,
        }

    @property
    def calibrated(self):
        return self.calibration is not None

    # ------------------------------------------------------------ kalibracja

    def window_frames(self, rate):
        """Dlugosc okna w pakietach przy danym tempie."""
        return max(5, int(round(rate * self.window_s)))

    def min_calibration_frames(self, ctx):
        return 3 * self.window_frames(ctx.rate)

    def begin_calibration(self):
        self.calibration = None
        self.state = State.CALIBRATING
        self.history.clear()
        self._reset_window()

    def calibration_failed(self):
        self.calibration = None
        self.state = State.NO_CALIBRATION

    def calibrate(self, frames, ctx):
        rate = ctx.rate
        window = self.window_frames(rate)
        step = max(1, window // 4)
        if len({len(f.amplitudes) for f in frames}) > 1:
            raise ValueError("Detektor obecnosci wymaga ramek jednej dlugosci "
                             "(filtr subcarrier_mask w lancuchu filtrow)")
        if len(frames) < window:
            raise ValueError(
                f"Za malo pakietow do kalibracji ({len(frames)}, potrzeba "
                f"co najmniej {window}). Wydluz kalibracje lub zwieksz tempo nadawania.")

        N = np.array([f.amplitudes for f in frames])
        profile = N.mean(axis=0)
        std = np.maximum(N.std(axis=0), MIN_STD)

        # Rozklad cech w pustym pokoju -> progi
        motions, deviations = [], []
        for i in range(0, len(N) - window + 1, step):
            m, d = compute_features(N[i:i + window], profile, std)
            motions.append(m)
            deviations.append(d)

        motion_threshold = float(np.percentile(motions, self.percentile)) * self.margin
        deviation_threshold = float(np.percentile(deviations, self.percentile)) * self.margin

        self.calibration = PresenceCalibration(
            window=window,
            step=step,
            profile=profile,
            std=std,
            motion_threshold=max(motion_threshold, MIN_THRESHOLD),
            deviation_threshold=max(deviation_threshold, MIN_THRESHOLD),
            packets_per_s=rate,
            n_frames=len(N),
        )
        self.state = State.EMPTY
        self._reset_window()
        return self.calibration.to_dict()

    def load_calibration(self, data):
        self.calibration = PresenceCalibration.from_dict(data)
        self.state = State.EMPTY
        self.history.clear()
        self._reset_window()

    def calibration_dict(self):
        return {} if self.calibration is None else self.calibration.to_dict()

    def describe(self):
        k = self.calibration
        if k is None:
            return ""
        return (f"{k.n_frames} pakietow, okno {k.window} pakietow, progi: "
                f"ruch {k.motion_threshold:.4f}, odchylenie {k.deviation_threshold:.3f}")

    # ------------------------------------------------------------- detekcja

    def process(self, frame):
        k = self.calibration
        if k is None:
            return []

        self._window.append(frame.amplitudes)
        if len(self._window) > k.window:
            self._window.popleft()
        if len(self._window) < k.window:
            return []

        # Cechy liczymy co `step` pakietow, nie przy kazdym
        self._since_eval += 1
        if self._since_eval < k.step:
            return []
        self._since_eval = 0

        motion, deviation = compute_features(np.array(self._window), k.profile, k.std)
        self.motion_score = motion / k.motion_threshold
        self.deviation_score = deviation / k.deviation_threshold

        if self.motion_score > 1.0:
            raw = State.MOTION
        elif self.deviation_score > 1.0:
            raw = State.STATIC
        else:
            raw = State.EMPTY

        event = self._hysteresis(raw, frame.time)
        self.history.append(
            (frame.time, self.motion_score, self.deviation_score, self.state.value))
        return [] if event is None else [event]

    def _hysteresis(self, raw, t):
        """Zmienia stan dopiero po `confirmations` zgodnych ocenach z rzedu."""
        if raw == self.state:
            self._candidate = None
            self._candidate_count = 0
            return None

        if raw != self._candidate:
            self._candidate = raw
            self._candidate_count = 0
        self._candidate_count += 1
        if self._candidate_count < self.confirmations:
            return None

        previous = self.state
        self.state = raw
        self._candidate = None
        self._candidate_count = 0
        return Event(t, self.name, "state_change", {
            "previous": previous.value,
            "state": raw.value,
            "motion_score": self.motion_score,
            "deviation_score": self.deviation_score,
            "window": self.calibration.window,
        })

    def snapshot(self):
        return {
            "state": self.state.value,
            "motion_score": self.motion_score,
            "deviation_score": self.deviation_score,
        }
