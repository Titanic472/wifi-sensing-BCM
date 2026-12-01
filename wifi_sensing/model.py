"""
Podstawowe typy danych wspolne dla calego pakietu.

Nic tu nie robi I/O ani nie czyta zegara.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
from typing import Any, Dict, NamedTuple, Optional

import numpy as np

# Typy wpisow w nagraniu i w strumieniu wejsciowym potoku
RAW = "RAW"      # surowa linia z odbiornika
LABEL = "LABEL"  # prawdziwy stan pomieszczenia od tej chwili
MARK = "MARK"    # znacznik programu: "NAZWA" albo "NAZWA {json}"


class State(str, Enum):
    """
    Stany detektora obecnosci. Wartosci sa zapisane w nagraniach (etykiety,
    znaczniki STAN), wiec nie wolno ich zmieniac.
    """

    EMPTY = "PUSTO"
    MOTION = "OBECNOSC_RUCH"
    STATIC = "OBECNOSC_BEZ_RUCHU"
    # Stany pomocnicze (nie sa etykietami): brak kalibracji, trwa kalibracja
    NO_CALIBRATION = "BRAK_KALIBRACJI"
    CALIBRATING = "KALIBRACJA"

    def __str__(self):
        return self.value


PRESENCE_STATES = (State.MOTION, State.STATIC)

# Klawisze w oknie wykresow ustawiajace etykiete (prawdziwy stan pokoju)
LABEL_KEYS = {
    "0": State.EMPTY.value,
    "1": State.MOTION.value,
    "2": State.STATIC.value,
}


class Entry(NamedTuple):
    """Jeden wpis strumienia wejsciowego (i jedna linia nagrania)."""

    time: float     # s od 1970, zaokraglone do mikrosekund
    kind: str       # RAW, LABEL albo MARK
    payload: str


@dataclass(frozen=True)
class Frame:
    """
    Jeden pakiet CSI.

    `amplitudes` i `blocks` zmieniaja filtry (maska podnosnych, normalizacja);
    reszta pol zostaje taka, jak przyszla z odbiornika.
    """

    time: float              # czas odebrania (s od 1970)
    source: str              # identyfikator zrodla, np. "serial:COM3"
    esp_ms: int              # znacznik czasu ESP32 (ms)
    values: np.ndarray       # surowe wartosci int8 z linii
    amplitudes: np.ndarray   # amplituda na podnosna
    # Dlugosci kolejnych blokow w `amplitudes` (osobne LTF z bufora CSI, np.
    # LLTF i HT-LTF); () = jeden blok. Ustawia filtr subcarrier_mask.
    blocks: tuple = ()

    def with_amplitudes(self, amplitudes, blocks=None):
        return Frame(self.time, self.source, self.esp_ms, self.values, amplitudes,
                     self.blocks if blocks is None else tuple(blocks))


@dataclass
class Event:
    """
    Zdarzenie z potoku, filtra albo detektora.

    `sender` to nazwa elementu (np. "presence", "pipeline"), `kind` typ
    zdarzenia (np. "state_change"). Odbiorcy moga dopisywac klucze do
    `data` (np. sciezke zapisanego pliku), dlatego slownik jest zmienny.
    """

    time: float
    sender: str
    kind: str
    data: Dict[str, Any] = field(default_factory=dict)


@dataclass
class CalibrationContext:
    """Informacje o zebranych danych kalibracyjnych, wspolne dla elementow."""

    collect_from: float   # od kiedy zbierano ramki (znacznik + opoznienie)
    end: float            # czas ostatniej zebranej ramki
    duration_s: float     # end - collect_from
    n_frames: int         # wszystkie zebrane ramki, dowolnej dlugosci
    rate: float           # n_frames / duration_s (pakiety na sekunde)
    min_frames: int = 0   # ile ramek potrzebuja detektory (sprawdza filtr wybierajacy ramki)


# ---------------------------------------------------------------- komendy

class Command:
    """Komenda z GUI (albo z programu) wykonywana przez watek potoku."""


@dataclass(frozen=True)
class StartCalibration(Command):
    """(Ponowna) kalibracja na pustym pokoju."""


@dataclass(frozen=True)
class SetLabel(Command):
    """Prawdziwy stan pomieszczenia od tej chwili."""

    label: str


@dataclass(frozen=True)
class LoadCalibration(Command):
    """Uzyj gotowej kalibracji (slownik w formacie pliku kalibracji)."""

    data: Dict[str, Any]
    path: Optional[str] = None


@dataclass(frozen=True)
class Observation:
    """
    Migawka po kazdej poprawnie sparsowanej ramce CSI (takze odrzuconej przez
    filtr i takze w czasie kalibracji). Na tym opiera sie ocena skutecznosci.
    """

    frame: Frame
    label: Optional[str]          # biezaca etykieta
    label_time: Optional[float]   # czas ostatniej zmiany etykiety
    calibrating: bool             # trwa kalibracja (oczekiwanie albo zbieranie)
    accepted: bool                # ramka przeszla filtry i trafila do detektorow
    detectors: Dict[str, Dict[str, Any]]  # nazwa -> detector.snapshot()

    @property
    def time(self):
        return self.frame.time
