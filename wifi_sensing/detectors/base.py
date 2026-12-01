"""
Interfejs detektora i rejestr detektorow.

Detektor dostaje ramki po filtrach i zwraca liste zdarzen (Event). Nie robi
I/O i nie czyta zegara: czas bierze z ramek. Kalibracja jest sterowana przez
potok (patrz pipeline.py):

    begin_calibration()              komenda kalibracji: zapomnij stan
    min_calibration_frames(ctx)      ile ramek potrzeba (sprawdza filtr)
    calibrate(frames, ctx) -> dict   ramki z pustego pokoju po filtrach
    calibration_failed()             kalibracja sie nie udala
    load_calibration(data)           sekcja z pliku kalibracji
    process(frame) -> [Event]        detekcja (tylko po kalibracji)
    snapshot() -> dict               stan do obserwacji (ocena, GUI)
"""

from __future__ import annotations


class Detector:
    """Interfejs detektora."""

    name = ""
    # False = detektor nie wymaga kalibracji: potok daje mu surowe ramki (przed
    # filtrami) takze bez kalibracji, pomija go przy kalibracji i w pliku
    # kalibracji. Nie dostaje ramek w czasie trwajacej kalibracji.
    requires_calibration = True

    def params(self):
        """Parametry z konfiguracji (zapisywane w nagraniu i wynikach)."""
        return {}

    @property
    def calibrated(self):
        return False

    def begin_calibration(self):
        """Zaczyna sie (ponowna) kalibracja: zapomnij kalibracje i stan."""

    def min_calibration_frames(self, ctx):
        """Minimalna liczba ramek kalibracyjnych przy tempie `ctx.rate`."""
        return 0

    def calibrate(self, frames, ctx):
        """
        Kalibracja na ramkach z pustego pokoju (juz po filtrach).

        Returns:
            dict - sekcja pliku kalibracji (JSON)

        Raises:
            ValueError: gdy z tych danych nie da sie skalibrowac
        """
        raise NotImplementedError

    def calibration_failed(self):
        """Kalibracja (tego albo innego elementu) sie nie udala."""

    def load_calibration(self, data):
        """Wczytuje sekcje zwrocona wczesniej przez calibrate()."""
        raise NotImplementedError

    def calibration_dict(self):
        return {}

    def describe(self):
        """Krotki opis kalibracji do konsoli."""
        return ""

    def process(self, frame):
        """Ramka po filtrach -> lista zdarzen (zwykle pusta)."""
        return []

    def snapshot(self):
        """Biezacy stan jako slownik prostych wartosci (bez historii)."""
        return {}


# Rejestr: nazwa w konfiguracji -> klasa
DETECTORS = {}


def register_detector(cls):
    DETECTORS[cls.name] = cls
    return cls


def build_detector(name, params=None):
    if name not in DETECTORS:
        raise ValueError(
            f"nieznany detektor {name!r} (dostepne: {', '.join(sorted(DETECTORS))})")
    return DETECTORS[name](**(params or {}))
