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

# Bufor CSI z ESP32 to kolejne pola LTF (LLTF, HT-LTF, ...), kazde po 64
# podnosne (HT20). Kazde pole ma wlasna skale: w nagraniach stosunek sredniej
# amplitudy HT-LTF do LLTF przeskakuje miedzy ok. 1.9 a 0.95 z pakietu na
# pakiet, wiec normalizacja musi dzialac na kazdym polu osobno.
LTF_SUBCARRIERS = 64

# Pierwsze 4 bajty bufora CSI (podnosne 0 i 1 pierwszego pola) sa na ESP32
# nieprawidlowe (first_word_invalid). Firmware je zeruje, a maska i tak je
# pomija, zeby nie zalezec od tego, czy zostaly wyzerowane.
INVALID_FIRST_SUBCARRIERS = 2


def block_sizes(mask):
    """
    Liczba aktywnych podnosnych w kazdym polu LTF (bez pustych pol).
    () = jeden blok: ramka ma jedno pole albo dlugosc nie jest wielokrotnoscia 64.
    """
    n = len(mask)
    if n <= LTF_SUBCARRIERS or n % LTF_SUBCARRIERS:
        return ()
    sizes = [int(np.count_nonzero(mask[i:i + LTF_SUBCARRIERS]))
             for i in range(0, n, LTF_SUBCARRIERS)]
    sizes = tuple(s for s in sizes if s > 0)
    return sizes if len(sizes) > 1 else ()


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
    zawsze zerowe). Dwie pierwsze podnosne bufora sa zawsze pomijane
    (INVALID_FIRST_SUBCARRIERS). Ramki o innej dlugosci sa potem odrzucane.

    Ramka po masce niesie `blocks`: ile aktywnych podnosnych przypada na
    kazde pole LTF, zeby normalizacja mogla dzialac na kazdym polu osobno.
    """

    name = "subcarrier_mask"

    def __init__(self, active_fraction=0.9):
        self.active_fraction = float(active_fraction)
        self.length = None
        self.mask = None
        self.blocks = ()
        self.rejected = 0   # ramki odrzucone przez inna dlugosc

    def params(self):
        return {"active_fraction": self.active_fraction}

    @property
    def calibrated(self):
        return self.mask is not None

    def reset(self):
        self.length = None
        self.mask = None
        self.blocks = ()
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
        mask[:INVALID_FIRST_SUBCARRIERS] = False
        if mask.sum() < MIN_ACTIVE_SUBCARRIERS:
            raise ValueError("Za malo aktywnych podnosnych w danych")
        self.length = int(length)
        self.mask = mask
        self.blocks = block_sizes(mask)
        self.rejected = 0
        return self.calibration_dict()

    def load_calibration(self, data):
        length = int(data["length"])
        mask = np.array(data["mask"], dtype=bool)
        if mask.shape != (length,):
            raise ValueError(f"maska ma {mask.size} pozycji, a dlugosc ramki to {length}")
        self.length = length
        self.mask = mask
        self.blocks = block_sizes(mask)
        self.rejected = 0

    def calibration_dict(self):
        if self.mask is None:
            return {}
        return {"length": self.length, "mask": self.mask.astype(int).tolist()}

    def describe(self):
        if self.mask is None:
            return ""
        text = f"{int(self.mask.sum())} aktywnych podnosnych (dlugosc ramki {self.length})"
        if self.blocks:
            text += ", pola LTF: " + " + ".join(str(n) for n in self.blocks)
        return text

    def apply(self, frame):
        if len(frame.amplitudes) != self.length:
            self.rejected += 1
            return None
        return frame.with_amplitudes(np.asarray(frame.amplitudes, dtype=float)[self.mask],
                                     blocks=self.blocks)


def normalize(amplitudes, blocks=()):
    """
    Dzieli amplitudy kazdego bloku przez srednia tego bloku; None, gdy
    ktoras srednia <= 0.

    ESP32 ma automatyczna regulacje wzmocnienia (AGC), ktora potrafi
    przeskalowac caly pakiet naraz, a pola LTF w jednym pakiecie maja
    w dodatku rozne, skaczace skale. Po normalizacji porownujemy ksztalt
    profilu amplitud w kazdym polu, a nie jego bezwzgledna skale.

    Args:
        amplitudes: amplitudy pakietu
        blocks: dlugosci kolejnych blokow (Frame.blocks); () albo dlugosci,
            ktore nie sumuja sie do dlugosci pakietu = jeden blok
    """
    a = np.asarray(amplitudes, dtype=float)
    if a.size == 0:
        return None
    sizes = tuple(blocks) if blocks and sum(blocks) == len(a) else (len(a),)
    out = np.empty_like(a)
    start = 0
    for n in sizes:
        segment = a[start:start + n]
        mean = float(np.mean(segment))
        if not mean > 0:
            return None
        out[start:start + n] = segment / mean
        start += n
    return out


class AgcNormalization(Filter):
    """Normalizacja AGC: amplitudy kazdego pola LTF / ich srednia (bez kalibracji)."""

    name = "agc_normalization"

    def apply(self, frame):
        normalized = normalize(frame.amplitudes, frame.blocks)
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
