"""
Formaty danych: linie CSI z odbiornika, pliki nagran i pliki kalibracji.

Plik nagrania (.tsv, UTF-8), wersja 1:

    # WIFI-CSI-NAGRANIE v1
    # {"start": "...", "port": "COM4", "detektor": {...}, "config": {...}}
    1733059200.123456<TAB>LABEL<TAB>PUSTO
    1733059200.150001<TAB>RAW<TAB>CSI,12345,3,-7,...
    1733059200.150120<TAB>RAW<TAB>RSSI,12345,-40
    1733059201.000000<TAB>MARK<TAB>KALIBRACJA_START

Kolumny: czas komputera (s od 1970, 6 miejsc po przecinku), typ wpisu, tresc.
- RAW   - surowa linia z portu szeregowego (tabulatory i konce linii
          zamienione na spacje)
- LABEL - prawdziwy stan pomieszczenia od tego momentu
- MARK  - znacznik: nazwa, opcjonalnie spacja i JSON z danymi

Znaczniki wejsciowe (potok je wykonuje, takze przy odtwarzaniu):
KALIBRACJA_START, KALIBRACJA_WCZYTANA {"plik", "kalibracja"}.
Znaczniki wyjsciowe (zapis tego, co sie stalo na zywo):
KALIBRACJA_KONIEC, KALIBRACJA_BLAD, STAN, ZDARZENIE.
"""

from __future__ import annotations

import json
import threading
import time
from pathlib import Path

import numpy as np

from .model import LABEL, MARK, RAW, Entry, LoadCalibration, SetLabel, StartCalibration

RECORDING_HEADER = "# WIFI-CSI-NAGRANIE v1"

MARK_CALIBRATION_START = "KALIBRACJA_START"
MARK_CALIBRATION_LOADED = "KALIBRACJA_WCZYTANA"
MARK_CALIBRATION_END = "KALIBRACJA_KONIEC"
MARK_CALIBRATION_ERROR = "KALIBRACJA_BLAD"
MARK_STATE = "STAN"
MARK_EVENT = "ZDARZENIE"

CALIBRATION_FORMAT = "wifi-sensing-kalibracja"
CALIBRATION_VERSION = 2


def now():
    """
    Czas komputera zaokraglony do mikrosekund.

    Tyle miejsc zapisuje nagranie, wiec potok na zywo i odtworzenie dostaja
    dokladnie te same liczby.
    """
    return round(time.time(), 6)


# ------------------------------------------------------------------ linie

def parse_csi_line(line):
    """
    Parsuje linie CSI,znacznik_czasu_ms,v1,v2,...

    Wartosci to int8 z bufora CSI ESP32, parami (ESP32 podaje [im, re];
    dla amplitudy kolejnosc nie ma znaczenia). Przy nieparzystej liczbie
    wartosci ostatnia jest pomijana (znane zachowanie, zostawione bez zmian).

    Returns:
        (esp_ms, values: np.ndarray int, amplitudes: np.ndarray float)

    Raises:
        ValueError: gdy linia jest niepelna albo uszkodzona
    """
    parts = line.split(",")
    if len(parts) < 3 or parts[0] != "CSI":
        raise ValueError("to nie jest pelna linia CSI")

    esp_ms = int(parts[1])
    values = np.array([int(x) for x in parts[2:]])

    pairs = values[: len(values) // 2 * 2].reshape(-1, 2).astype(float)
    amplitudes = np.sqrt((pairs ** 2).sum(axis=1))
    return esp_ms, values, amplitudes


def parse_rssi_line(line):
    """RSSI,znacznik_ms,wartosc -> int albo None."""
    parts = line.split(",")
    if len(parts) >= 3:
        try:
            return int(parts[2])
        except ValueError:
            return None
    return None


def sanitize(text):
    """Tabulator i nowa linia rozbilyby format - zamieniamy na spacje."""
    return text.replace("\t", " ").replace("\r", " ").replace("\n", " ")


# ---------------------------------------------------------------- znaczniki

def format_mark(name, data=None):
    return name if data is None else f"{name} {json.dumps(data, ensure_ascii=False)}"


def split_mark(payload):
    """'NAZWA {json}' -> (NAZWA, dict albo None)."""
    name, _, rest = payload.partition(" ")
    if not rest:
        return name, None
    try:
        return name, json.loads(rest)
    except json.JSONDecodeError:
        return name, None


def entry_for_command(command, t):
    """Komenda -> wpis nagrania (tak trafia do pliku i do potoku)."""
    if isinstance(command, SetLabel):
        return Entry(t, LABEL, sanitize(command.label))
    if isinstance(command, StartCalibration):
        return Entry(t, MARK, MARK_CALIBRATION_START)
    if isinstance(command, LoadCalibration):
        data = {"plik": None if command.path is None else str(command.path),
                "kalibracja": command.data}
        return Entry(t, MARK, format_mark(MARK_CALIBRATION_LOADED, data))
    raise TypeError(f"nieznana komenda: {command!r}")


# ---------------------------------------------------------------- nagrania

class RecordingWriter:
    """
    Zapisuje wpisy do pliku nagrania. Bezpieczny watkowo (zapis i zamkniecie
    moga przyjsc z roznych watkow).
    """

    def __init__(self, path, metadata=None, label=None):
        self.path = Path(path)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._file = open(self.path, "w", encoding="utf-8", newline="\n")
        self._lock = threading.Lock()
        self._last_flush = time.monotonic()
        self.lines_written = 0

        self._file.write(RECORDING_HEADER + "\n")
        self._file.write("# " + json.dumps(dict(metadata or {}), ensure_ascii=False) + "\n")
        if label is not None:
            self.set_label(label)

    def write(self, entry):
        self._write(entry.time, entry.kind, entry.payload)

    def _write(self, t, kind, payload):
        payload = sanitize(payload)
        with self._lock:
            if self._file.closed:
                return
            self._file.write(f"{t:.6f}\t{kind}\t{payload}\n")
            self.lines_written += 1
            # Zapis na dysk co ok. 1 s - przy awarii tracimy najwyzej tyle
            if time.monotonic() - self._last_flush > 1.0:
                self._file.flush()
                self._last_flush = time.monotonic()

    def write_raw(self, line, time=None):
        self._write(now() if time is None else time, RAW, line)

    def set_label(self, label, time=None):
        self._write(now() if time is None else time, LABEL, label)

    def mark(self, name, data=None, time=None):
        self._write(now() if time is None else time, MARK, format_mark(name, data))

    @property
    def closed(self):
        return self._file.closed

    def close(self):
        with self._lock:
            if not self._file.closed:
                self._file.close()


def read_recording(path):
    """
    Wczytuje plik nagrania.

    Returns:
        (metadata: dict, entries: lista Entry(time, kind, payload) w kolejnosci z pliku)
    """
    metadata = {}
    entries = []
    with open(Path(path), encoding="utf-8") as f:
        first = f.readline().rstrip("\n")
        if first != RECORDING_HEADER:
            raise ValueError(f"{path}: to nie jest plik nagrania ({first[:40]!r})")
        for line in f:
            line = line.rstrip("\n")
            if not line:
                continue
            if line.startswith("# "):
                try:
                    metadata.update(json.loads(line[2:]))
                except json.JSONDecodeError:
                    pass
                continue
            parts = line.split("\t", 2)
            if len(parts) != 3:
                continue  # uszkodzona linia (np. przerwany zapis)
            try:
                t = float(parts[0])
            except ValueError:
                continue
            entries.append(Entry(t, parts[1], parts[2]))
    return metadata, entries


# --------------------------------------------------------------- kalibracje
#
# Plik kalibracji w wersji 2 (JSON):
#   {"format": "wifi-sensing-kalibracja", "version": 2, "created": "...",
#    "context": {...}, "filters": {nazwa: {...}}, "detectors": {nazwa: {...}}}
# Wersja 1 (stary DetektorObecnosci) to plaski slownik z polskimi kluczami
# (dlugosc, maska, profil, ...). Czytamy obie.

def is_calibration_v1(data):
    return isinstance(data, dict) and "dlugosc" in data and "maska" in data


def calibration_from_v1(d):
    """Kalibracja w starym formacie -> wersja 2 (maska, normalizacja, obecnosc)."""
    return {
        "format": CALIBRATION_FORMAT,
        "version": CALIBRATION_VERSION,
        "created": d.get("utworzono"),
        "context": {"rate": float(d["pakiety_na_s"])},
        "filters": {
            "subcarrier_mask": {"length": int(d["dlugosc"]),
                                "mask": [int(bool(v)) for v in d["maska"]]},
            "agc_normalization": {},
        },
        "detectors": {
            "presence": {
                "window": int(d["okno"]),
                "step": int(d["krok"]),
                "profile": list(d["profil"]),
                "std": list(d["odchylenie"]),
                "motion_threshold": float(d["prog_ruchu"]),
                "deviation_threshold": float(d["prog_odchylenia"]),
                "packets_per_s": float(d["pakiety_na_s"]),
                "n_frames": int(d["liczba_pakietow"]),
            },
        },
    }


def normalize_calibration(data):
    """Slownik kalibracji (v1 albo v2) -> v2. ValueError, gdy format nieznany."""
    if is_calibration_v1(data):
        return calibration_from_v1(data)
    if (isinstance(data, dict) and data.get("format") == CALIBRATION_FORMAT
            and isinstance(data.get("filters"), dict)
            and isinstance(data.get("detectors"), dict)):
        return data
    raise ValueError("nieznany format kalibracji")


def read_calibration(path):
    with open(Path(path), encoding="utf-8") as f:
        return normalize_calibration(json.load(f))


def write_calibration(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2)
    return path
