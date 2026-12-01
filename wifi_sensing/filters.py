"""
Filtry: przetwarzanie wstepne ramek przed detektorami.

Lancuch filtrow pochodzi z konfiguracji ([filters] chain). Kazdy filtr:
- `calibrate(frames, ctx)` uczy sie na ramkach z pustego pokoju (dostaje
  wynik poprzednich filtrow) i zwraca sekcje pliku kalibracji,
- `load_calibration(data)` wczytuje taka sekcje,
- `apply(frame)` zwraca przetworzona ramke albo None (ramka odrzucona).

Filtry nie robia I/O i nie czytaja zegara.
"""

from __future__ import annotations

from collections import Counter

import numpy as np

# Najmniej aktywnych podnosnych, przy ktorych kalibracja ma sens
MIN_ACTIVE_SUBCARRIERS = 4


class Filter:
    """Interfejs filtra."""

    name = ""

    def params(self):
        """Parametry z konfiguracji (zapisywane w nagraniu i wynikach)."""
        return {}

    @property
    def calibrated(self):
        return True

    def reset(self):
        """Zapomina kalibracje (przed nowa kalibracja albo po bledzie)."""

    def calibrate(self, frames, ctx):
        """
        Uczy sie na ramkach z pustego pokoju. Filtr, ktory wybiera ramki,
        sprawdza tez `ctx.min_frames` (ile ramek potrzebuja detektory).

        Returns:
            dict - sekcja pliku kalibracji (JSON)

        Raises:
            ValueError: gdy z tych danych nie da sie skalibrowac
        """
        return {}

    def load_calibration(self, data):
        """Wczytuje sekcje zwrocona wczesniej przez calibrate()."""

    def calibration_dict(self):
        return {}

    def describe(self):
        """Krotki opis kalibracji do konsoli (pusty = nic do pokazania)."""
        return ""

    def apply(self, frame):
        return frame


class SubcarrierMask(Filter):
    """
    Wybiera ramki o dominujacej dlugosci i aktywne podnosne.

    ESP32 moze dawac pakiety o roznej dlugosci (zaleznie od typu ramki).
    W kalibracji bierzemy najczestsza dlugosc, a aktywne sa podnosne
    niezerowe w zdecydowanej wiekszosci pakietow (podnosne ochronne i DC sa
    zawsze zerowe). Ramki o innej dlugosci sa potem odrzucane.
    """

    name = "subcarrier_mask"

    def __init__(self, active_fraction=0.9):
        self.active_fraction = float(active_fraction)
        self.length = None
        self.mask = None
        self.rejected = 0   # ramki odrzucone przez inna dlugosc

    def params(self):
        return {"active_fraction": self.active_fraction}

    @property
    def calibrated(self):
        return self.mask is not None

    def reset(self):
        self.length = None
        self.mask = None
        self.rejected = 0

    def calibrate(self, frames, ctx):
        if not frames:
            raise ValueError("Brak pakietow w czasie kalibracji")
        length, _ = Counter(len(f.amplitudes) for f in frames).most_common(1)[0]
        A = np.array([f.amplitudes for f in frames if len(f.amplitudes) == length])
        if len(A) < ctx.min_frames:
            raise ValueError(
                f"Za malo pakietow do kalibracji ({len(A)}, potrzeba "
                f"co najmniej {ctx.min_frames}). Wydluz kalibracje lub zwieksz "
                f"tempo nadawania."
            )
        mask = (A > 0).mean(axis=0) > self.active_fraction
        if mask.sum() < MIN_ACTIVE_SUBCARRIERS:
            raise ValueError("Za malo aktywnych podnosnych w danych")
        self.length = int(length)
        self.mask = mask
        self.rejected = 0
        return self.calibration_dict()

    def load_calibration(self, data):
        length = int(data["length"])
        mask = np.array(data["mask"], dtype=bool)
        if mask.shape != (length,):
            raise ValueError(f"maska ma {mask.size} pozycji, a dlugosc ramki to {length}")
        self.length = length
        self.mask = mask
        self.rejected = 0

    def calibration_dict(self):
        if self.mask is None:
            return {}
        return {"length": self.length, "mask": self.mask.astype(int).tolist()}

    def describe(self):
        if self.mask is None:
            return ""
        return f"{int(self.mask.sum())} aktywnych podnosnych (dlugosc ramki {self.length})"

    def apply(self, frame):
        if len(frame.amplitudes) != self.length:
            self.rejected += 1
            return None
        return frame.with_amplitudes(np.asarray(frame.amplitudes, dtype=float)[self.mask])


def normalize(amplitudes):
    """
    Dzieli amplitudy pakietu przez ich srednia; None, gdy srednia <= 0.

    ESP32 ma automatyczna regulacje wzmocnienia (AGC), ktora potrafi
    przeskalowac caly pakiet naraz. Po normalizacji porownujemy ksztalt
    profilu amplitud, a nie jego bezwzgledna skale.
    """
    mean = float(np.mean(amplitudes))
    if mean <= 0:
        return None
    return amplitudes / mean


class AgcNormalization(Filter):
    """Normalizacja AGC: amplitudy pakietu / ich srednia (bez kalibracji)."""

    name = "agc_normalization"

    def apply(self, frame):
        normalized = normalize(frame.amplitudes)
        if normalized is None:
            return None
        return frame.with_amplitudes(normalized)


# Rejestr: nazwa w konfiguracji -> klasa
FILTERS = {}


def register_filter(cls):
    FILTERS[cls.name] = cls
    return cls


for _cls in (SubcarrierMask, AgcNormalization):
    register_filter(_cls)


def build_filter(name, params=None):
    if name not in FILTERS:
        raise ValueError(f"nieznany filtr {name!r} (dostepne: {', '.join(sorted(FILTERS))})")
    return FILTERS[name](**(params or {}))
